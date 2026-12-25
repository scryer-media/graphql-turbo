use std::{future::Future, pin::Pin, sync::atomic::Ordering, task::Poll};

use crate::{
    ContextBase, ContextSelectionSet, JsonWriter, Positioned, QueryPathNode, QueryPathSegment,
    ServerResult, Value,
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Source},
    },
    resolver_utils::{
        WriteScope,
        container::{BoxFieldResult, ContainerType, Way, part_of, resolve_field},
        turns::Turns,
        value::write_view,
    },
};

/// Resolves an object: its fields, and their text.
///
/// Resolvers run first, and the text is only written once all of their values
/// are there. Until then an object that waits is no more than their futures,
/// and what it writes is still at hand when it is copied to where it belongs.
pub(crate) struct ResolveObject<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    object: &'a dyn ContainerType,
    fields: Fields<'a>,
    query_root: bool,
    set: Option<Set<'a>>,
}

/// Which object of an operation is resolved.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Root {
    /// The query object, with the fields that every schema has.
    Query,
    /// The mutation object, whose fields are resolved one after the other.
    Mutation,
}

impl<'a> ResolveObject<'a> {
    pub(crate) fn new(ctx: &'a ContextSelectionSet<'a>, object: &'a dyn ContainerType) -> Self {
        Self {
            ctx,
            object,
            fields: Fields::new(!object.table().serial),
            query_root: false,
            set: None,
        }
    }

    pub(crate) fn root(
        ctx: &'a ContextSelectionSet<'a>,
        object: &'a dyn ContainerType,
        root: Root,
    ) -> Self {
        Self {
            ctx,
            object,
            fields: Fields::new(root == Root::Query),
            query_root: root == Root::Query,
            set: None,
        }
    }

    fn set(&self) -> ServerResult<Set<'a>> {
        let scope = WriteScope::new(self.ctx);
        let plan = scope.plan(&self.ctx.item.node, self.object)?;
        let hooks = self.ctx.query_env.extensions.has_resolve_hooks();
        Ok(Set {
            way: Way {
                type_name: &plan.type_name,
                hooks,
                query_root: self.query_root,
            },
            each: hooks
                || !self.fields.parallel
                || (self.query_root && crate::types::introspection_only(self.ctx)),
            scope,
            plan,
            ctx: self.ctx,
            object: self.object,
        })
    }
}

impl Future for ResolveObject<'_> {
    type Output = ServerResult<Value>;

    fn poll(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let set = match &this.set {
            Some(set) => set,
            None => {
                let set = this.set()?;
                this.set.insert(set)
            }
        };
        this.fields.poll(cx, set)
    }
}

/// A field that turned out to have to wait after the text around it was
/// written: where it goes in the text, and the future that resolves it.
struct LateField<'a> {
    hole: usize,
    value: BoxFieldResult<'a>,
}

/// A field that needs more than writing what the object holds.
enum Slot<'a> {
    /// Its resolver has not been polled yet.
    New(BoxFieldResult<'a>),
    /// Its resolver waits for something.
    Waiting(BoxFieldResult<'a>),
    /// Its value is there.
    Done(Value),
    /// The object holds it, and it is written with the rest unless something in
    /// it has to wait.
    Held,
}

/// How far an object is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Make the futures of the fields with a resolver.
    Start,
    /// Wait for them.
    Wait,
    /// The text is there but for a few fields.
    WaitLate,
}

/// How far the fields of an object are.
struct Fields<'a> {
    step: Step,
    /// Whether the fields may run side by side. Otherwise a field must only
    /// resolve once every field before it has.
    parallel: bool,
    slots: Vec<Slot<'a>>,
    /// How many slots are `New` or `Waiting`.
    unresolved: usize,
    /// How many slots are `Held`.
    held: usize,
    /// The next slot, in the steps that go over the fields.
    next: usize,
    turns: Turns,
    /// The text, from the step that writes it.
    out: Option<JsonWriter>,
    late: Vec<LateField<'a>>,
}

impl<'a> Fields<'a> {
    const fn new(parallel: bool) -> Self {
        Fields {
            step: Step::Start,
            parallel,
            slots: Vec::new(),
            unresolved: 0,
            held: 0,
            next: 0,
            turns: Turns::new(),
            out: None,
            late: Vec::new(),
        }
    }

    /// Takes the object as far as it gets.
    fn poll(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> Poll<ServerResult<Value>> {
        if self.step == Step::Start {
            self.start(set);
            self.step = Step::Wait;
            self.poll_new(cx)?;
        } else if self.step == Step::Wait {
            self.poll_woken(cx)?;
        }
        if self.step == Step::Wait {
            if self.unresolved > 0 && self.held > 0 {
                self.next = 0;
                self.start_held(set);
                self.poll_new(cx)?;
            }
            if self.unresolved > 0 {
                return Poll::Pending;
            }
            self.next = 0;
            self.write(set);
            self.out.get_or_insert_with(start_object).close();
            self.step = Step::WaitLate;
        }
        let out = self.out.get_or_insert_with(start_object);
        let mut waiting = Vec::new();
        for mut field in std::mem::take(&mut self.late) {
            match field.value.as_mut().poll(cx)? {
                Poll::Ready(value) => out.fill(field.hole, value.unwrap_or_default()),
                Poll::Pending => waiting.push(field),
            }
        }
        self.late = waiting;
        if self.late.is_empty()
            && let Some(out) = self.out.take()
        {
            Poll::Ready(Ok(out.finish()))
        } else {
            Poll::Pending
        }
    }

    /// Polls the resolvers that were just made.
    fn poll_new(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx);
        }
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if let Slot::New(future) = slot {
                let mut cx = std::task::Context::from_waker(self.turns.waker(at, cx.waker()));
                match future.as_mut().poll(&mut cx)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value.unwrap_or_default());
                    }
                    Poll::Pending => {
                        if let Slot::New(future) = std::mem::replace(slot, Slot::Held) {
                            *slot = Slot::Waiting(future);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Polls the resolvers that wait and may go on.
    fn poll_woken(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx);
        }
        let (slots, unresolved) = (&mut self.slots, &mut self.unresolved);
        self.turns.begin(cx.waker());
        self.turns.each(0, slots.len(), cx.waker(), |at, cx| {
            if let Slot::Waiting(future) = &mut slots[at]
                && let Poll::Ready(value) = future.as_mut().poll(cx)?
            {
                *unresolved -= 1;
                slots[at] = Slot::Done(value.unwrap_or_default());
            }
            Ok(())
        })
    }

    /// Polls the resolvers up to the first one that waits.
    fn poll_in_order(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        for slot in &mut self.slots {
            if let Slot::New(future) | Slot::Waiting(future) = slot {
                match future.as_mut().poll(cx)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value.unwrap_or_default());
                    }
                    Poll::Pending => break,
                }
            }
        }
        Ok(())
    }

    fn start(&mut self, set: &Set<'a>) {
        self.slots.reserve_exact(if set.each {
            set.plan.fields.len()
        } else {
            set.plan.slots
        });
        let start_held = set.plan.nested_waits.load(Ordering::Relaxed);
        for planned in &set.plan.fields {
            let slot = match planned.source {
                Source::Typename => continue,
                Source::Now(_) if !set.each => continue,
                Source::Nested(slot) if !set.each => {
                    if start_held {
                        self.held_slot(set, planned, slot)
                    } else {
                        self.held += 1;
                        Slot::Held
                    }
                }
                _ => {
                    self.unresolved += 1;
                    Slot::New(Self::resolve(set, planned))
                }
            };
            self.slots.push(slot);
        }
    }

    fn start_held(&mut self, set: &Set<'a>) {
        for planned in &set.plan.fields {
            if !Self::has_slot(set, planned) {
                continue;
            }
            if let (Source::Nested(slot), Slot::Held) = (planned.source, &self.slots[self.next]) {
                self.held -= 1;
                self.slots[self.next] = self.held_slot(set, planned, slot);
            }
            self.next += 1;
        }
    }

    /// Writes a field the object holds beside the text, or starts its resolver
    /// if it has to wait.
    fn held_slot(&mut self, set: &Set<'a>, planned: &'a PlannedField, slot: u16) -> Slot<'a> {
        let mut out = JsonWriter::default();
        if set.write_held(planned, slot, &mut out) {
            Slot::Done(out.finish())
        } else {
            self.unresolved += 1;
            Slot::New(Self::resolve(set, planned))
        }
    }

    fn write(&mut self, set: &Set<'a>) {
        let plan = set.plan;
        let mut out = self.out.take().unwrap_or_else(|| {
            let mut out = JsonWriter::with_capacity(plan.size.load(Ordering::Relaxed));
            out.raw("{");
            out
        });
        for planned in &plan.fields {
            begin_field(planned, &mut out);
            let mut resolved = None;
            if Self::has_slot(set, planned) {
                if let Slot::Done(value) = std::mem::replace(&mut self.slots[self.next], Slot::Held)
                {
                    resolved = Some(value);
                }
                self.next += 1;
            }
            match (resolved, planned.source) {
                (Some(value), _) => out.put(value),
                (None, Source::Typename) => out.string(&plan.type_name),
                (None, source) => {
                    let mark = out.mark();
                    let written = match source {
                        Source::Now(slot) | Source::Nested(slot) => {
                            set.write_held(planned, slot, &mut out)
                        }
                        _ => false,
                    };
                    if !written {
                        out.rollback(mark);
                        if matches!(source, Source::Nested(_)) {
                            plan.nested_waits.store(true, Ordering::Relaxed);
                        }
                        self.late.push(LateField {
                            hole: out.hole(),
                            value: Self::resolve(set, planned),
                        });
                    }
                }
            }
        }
        note_size(plan, out.len() + 1);
        self.out = Some(out);
    }

    /// Whether [`Fields::start`] made a slot for the field.
    fn has_slot(set: &Set<'a>, planned: &PlannedField) -> bool {
        match planned.source {
            Source::Typename => false,
            Source::Now(_) => set.each,
            _ => true,
        }
    }

    /// The future of a field's resolver.
    fn resolve(set: &Set<'a>, planned: &'a PlannedField) -> BoxFieldResult<'a> {
        let field = &planned.field;
        let ctx = ContextBase {
            path_node: Some(QueryPathNode {
                parent: set.ctx.path_node.as_ref(),
                segment: QueryPathSegment::Name(&field.node.response_key().node),
            }),
            is_for_introspection: set.ctx.is_for_introspection,
            item: field,
            schema_env: set.ctx.schema_env,
            query_env: set.ctx.query_env,
            execute_data: set.ctx.execute_data,
        };
        resolve_field(set.object, planned, set.way, ctx)
    }
}

/// An object and the fields that are asked of it.
struct Set<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    object: &'a dyn ContainerType,
    scope: WriteScope<'a>,
    plan: &'a Plan,
    way: Way<'a>,
    /// Whether every field goes through its resolver, those the object holds as
    /// well.
    each: bool,
}

impl<'a> Set<'a> {
    fn write_held(&self, planned: &PlannedField, slot: u16, out: &mut JsonWriter) -> bool {
        write_held(self.object, planned, slot, self.scope, out)
    }
}

/// Writes a field that the object holds, unless something in it has to wait.
pub(super) fn write_held(
    object: &dyn ContainerType,
    planned: &PlannedField,
    slot: u16,
    scope: WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    part_of(object, planned)
        .is_some_and(|part| write_view(&part.held(slot), scope, &planned.field, out))
}

/// Notes how long the text of an object is, for the room the next one gets.
///
/// It follows what is typical. One huge object may at most double the room, as
/// each of the many small ones that come after it would get that much, and may
/// hold it until the whole response is written. A few large ones in a row reach
/// their size soon enough.
pub(super) fn note_size(plan: &Plan, len: usize) {
    let before = plan.size.load(Ordering::Relaxed);
    let next = if len < before {
        before - (before - len) / 2
    } else {
        len.min((before * 2).max(512))
    };
    plan.size.store(next, Ordering::Relaxed);
}

/// The text of an object that has no fields yet.
fn start_object() -> JsonWriter {
    let mut out = JsonWriter::default();
    out.raw("{");
    out
}

/// Writes a field's key, and the comma before it unless it is the first.
pub(super) fn begin_field(planned: &PlannedField, out: &mut JsonWriter) {
    if out.ends_with(b'{') {
        out.raw(&planned.key[1..]);
    } else {
        out.raw(&planned.key);
    }
}

/// Writes a whole object if none of its fields has to wait. When it returns
/// `false`, the caller takes back what was written.
pub(super) fn write_object_now(
    object: &dyn ContainerType,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    // An error is reported by the resolver that then runs instead.
    let Ok(plan) = scope.plan(&field.node.selection_set.node, object) else {
        return false;
    };
    if !plan.immediate.load(Ordering::Relaxed) {
        return false;
    }
    out.raw("{");
    for planned in &plan.fields {
        begin_field(planned, out);
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) | Source::Nested(slot)
                if write_held(object, planned, slot, scope, out) => {}
            _ => {
                plan.immediate.store(false, Ordering::Relaxed);
                return false;
            }
        }
    }
    out.raw("}");
    true
}
