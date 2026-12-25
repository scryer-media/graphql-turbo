use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::atomic::Ordering,
    task::{Poll, Waker, ready},
};

use graphql_turbo_value::{Key, Mark};

use crate::{
    Context, ContextBase, ContextSelectionSet, Error, ErrorCode, JsonWriter, Positioned,
    QueryPathNode, ServerError, ServerResult, Value,
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Source},
    },
    resolver_utils::{
        WriteScope,
        container::{
            ContainerType, FieldFuture, Way, failed, finish, finish_field, finish_list, part_of,
            resolve_field,
        },
        list::{Begun, begin_items},
        output::{Call, Kind, Returned, Started, Waiting, resolver_error},
        plan::field_path,
        rows::may_batch,
        turns::Turns,
        value::{Wrote, write_leaf, write_now, write_view},
    },
};

/// Which object of an operation is resolved.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Root {
    /// The query object, with the fields that every schema has.
    Query,
    /// The mutation object, whose fields are resolved one after the other.
    Mutation,
}

/// Resolves an object: its fields, and their text. `root` is for the object an
/// operation starts with.
///
/// Resolvers run first, and the text is only written once all of their values
/// are there. Until then an object that waits is no more than their futures,
/// and what it writes is still at hand when it is copied to where it belongs.
pub(crate) async fn resolve_object<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    object: &'a dyn ContainerType,
    root: Option<Root>,
) -> ServerResult<Value> {
    let query_root = root == Some(Root::Query);
    let parallel = match root {
        Some(root) => root == Root::Query,
        None => !object.table().serial,
    };
    let scope = WriteScope::new(ctx);
    let plan = scope.plan(&ctx.item.node, object)?;
    let hooks = ctx.query_env.extensions.has_resolve_hooks();
    let each = hooks || !parallel || (query_root && crate::types::introspection_only(ctx));
    let set = Set {
        way: Way {
            type_name: &plan.type_name,
            hooks,
            query_root,
        },
        each,
        scope,
        plan,
        ctx,
        object,
    };
    // The resolvers of plain fields borrow these. An object has one most often.
    let (one, many);
    let contexts = if set.each || plan.plain == 0 {
        &[]
    } else {
        let mut contexts = plan
            .fields
            .iter()
            .filter(|planned| planned.is_plain() && !set.is_meta(planned))
            .map(|planned| set.context(planned));
        if plan.plain == 1 {
            one = contexts.next();
            one.as_slice()
        } else {
            let mut list = Vec::with_capacity(plan.plain);
            list.extend(contexts);
            many = list;
            many.as_slice()
        }
    };
    let mut fields = Fields::new(parallel);
    if set.each || plan.waits.load(Ordering::Relaxed) {
        fields.start(&set, contexts)?;
    } else {
        fields.step = Step::Straight;
    }
    poll_fn(|cx| fields.poll(cx, &set, contexts)).await
}

/// A field that turned out to have to wait after the text around it was
/// written: where it goes in the text, and the future that resolves it.
struct LateField<'a> {
    hole: usize,
    resolver: Resolver<'a>,
}

/// A field that has nothing but a resolver.
#[derive(Clone, Copy)]
struct Plain<'a> {
    ctx: &'a Context<'a>,
    /// See [`PlannedField::nullable`].
    nullable: bool,
}

/// How far the resolver of a field is.
enum Resolver<'a> {
    /// It is called once it is polled. There is no guard, and nothing else that
    /// comes before it.
    Plain(&'a dyn ContainerType, u16, Plain<'a>),
    /// It was called, and has not returned.
    Called(Waiting<'a>, Plain<'a>),
    /// All there is to do for the field.
    Whole(FieldFuture<'a>),
}

impl<'a> Resolver<'a> {
    /// Polls it for the first time, and writes the value if it is there. Gives
    /// the resolver back if it has to wait.
    fn start(
        mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
        out: &mut JsonWriter,
    ) -> ServerResult<Option<Self>> {
        if let Self::Plain(object, slot, plain) = self {
            return start_plain(object, slot, plain, cx, scope, out);
        }
        match self.poll(cx, scope)? {
            Poll::Ready(value) => {
                out.put(value);
                Ok(None)
            }
            Poll::Pending => Ok(Some(self)),
        }
    }

    fn poll(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> Poll<ServerResult<Value>> {
        let (result, plain) = match self {
            Self::Plain(object, slot, plain) => {
                let plain = *plain;
                match object.call(*slot, plain.ctx).start(plain.ctx) {
                    Ok(Started::Returned(result)) => (result, plain),
                    Ok(Started::Waits(mut future)) => match Pin::new(&mut future).poll(cx) {
                        Poll::Ready(result) => (result, plain),
                        Poll::Pending => {
                            *self = Self::Called(future, plain);
                            return Poll::Pending;
                        }
                    },
                    Err(err) => return Poll::Ready(failed(plain.ctx, plain.nullable, err)),
                }
            }
            Self::Called(future, plain) => (ready!(Pin::new(future).poll(cx)), *plain),
            Self::Whole(future) => {
                return future.as_mut().poll(cx).map_ok(Option::unwrap_or_default);
            }
        };
        let Plain { ctx, nullable } = plain;
        let returned = match result {
            Ok(returned) => returned,
            Err(err) => {
                return Poll::Ready(failed(ctx, nullable, resolver_error(ctx, err)));
            }
        };
        let returned = match returned.into_value() {
            Ok(value) => return Poll::Ready(Ok(value)),
            Err(returned) => returned,
        };
        // A list of scalars, most likely.
        if ctx.item.node.selection_set.node.items.is_empty() {
            let mut out = JsonWriter::default();
            if let Wrote::Done = write_view(&returned.0, scope, None, ctx.item, &mut out) {
                return Poll::Ready(Ok(out.finish()));
            }
        }
        *self = Self::Whole(finish_field(returned, ctx, nullable));
        self.poll(cx, scope)
    }
}

/// The same as [`Resolver::start`] for a field that has nothing but a resolver.
#[inline]
fn start_plain<'a>(
    object: &'a dyn ContainerType,
    slot: u16,
    plain: Plain<'a>,
    cx: &mut std::task::Context<'_>,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> ServerResult<Option<Resolver<'a>>> {
    let mut call = object.call(slot, plain.ctx);
    // Most return at once, and are written from where they are.
    if let Some(future) = call.waiting() {
        match Pin::new(future).poll(cx) {
            Poll::Pending => {}
            Poll::Ready(Ok(returned)) if write_leaf(&returned.0, scope, out) => {
                // There is nothing in it to drop, see `write_now`.
                std::mem::forget(returned);
                return Ok(None);
            }
            Poll::Ready(result) => return write_result(result, plain, cx, scope, out),
        }
    }
    match call.start(plain.ctx) {
        Ok(Started::Returned(result)) => write_result(result, plain, cx, scope, out),
        Ok(Started::Waits(future)) => Ok(Some(Resolver::Called(future, plain))),
        Err(err) => write_failed(plain, err, out),
    }
}

/// Writes what became of a resolver. If something in it has to wait, this gives
/// what resolves it.
#[inline(never)]
fn write_result<'a>(
    result: Result<Returned<'a>, Error>,
    plain: Plain<'a>,
    cx: &mut std::task::Context<'_>,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> ServerResult<Option<Resolver<'a>>> {
    let ctx = plain.ctx;
    let returned = match result {
        Ok(returned) => returned,
        Err(err) => return write_failed(plain, resolver_error(ctx, err), out),
    };
    let mark = out.mark();
    match write_returned(&returned, scope, ctx, out) {
        Ok(None) => Ok(None),
        Ok(Some(Rest::Whole)) => {
            out.rollback(mark);
            let future = finish_field(returned, ctx, plain.nullable);
            Resolver::Whole(future).start(cx, scope, out)
        }
        Ok(Some(Rest::Items(items))) => {
            let begun = Begun {
                out: out.split_off(mark),
                items,
            };
            let future = finish_list(returned, begun, ctx, plain.nullable);
            Resolver::Whole(future).start(cx, scope, out)
        }
        Err(err) => {
            out.rollback(mark);
            write_failed(plain, *err, out)
        }
    }
}

#[cold]
#[inline(never)]
fn write_failed<'a>(
    plain: Plain<'a>,
    err: ServerError,
    out: &mut JsonWriter,
) -> ServerResult<Option<Resolver<'a>>> {
    out.put(failed(plain.ctx, plain.nullable, err)?);
    Ok(None)
}

/// What is left of a value once all that is there is written.
enum Rest {
    /// Nothing is written.
    Whole,
    /// The items of the list after this many, which are written.
    Items(usize),
}

/// Writes what a resolver returned as far as nothing in it has to wait. It may
/// call the resolvers of the objects in it.
fn write_returned(
    returned: &Returned<'_>,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<Option<Rest>, Box<ServerError>> {
    if write_leaf(&returned.0, scope, out) {
        return Ok(None);
    }
    let (at, field) = (ctx.path_node.as_ref(), ctx.item);
    let view = returned.0.opened();
    if let Some(items) = view.as_items()
        && !may_batch(items, scope, field)
    {
        let mark = out.mark();
        return match begin_items(items, scope, at, field, out) {
            Ok(rest) => Ok(rest.map(Rest::Items)),
            Err(err) if view.nullable => {
                out.rollback(mark);
                out.null();
                ctx.add_error(*err);
                Ok(None)
            }
            Err(err) => Err(err),
        };
    }
    match write_view(&view, scope, at, field, out) {
        Wrote::Done => Ok(None),
        Wrote::Failed(err) => Err(err),
        Wrote::Waits => Ok(Some(Rest::Whole)),
    }
}

/// A field that needs more than writing what the object holds.
enum Slot<'a> {
    /// Its resolver has not been polled yet.
    New(Resolver<'a>),
    /// Its resolver waits for something.
    Waiting(Resolver<'a>),
    /// Its value is there.
    Done(Value),
    /// The object holds it, and it is written with the rest unless something in
    /// it has to wait.
    Held,
}

/// How far an object is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Go over the fields once, and write all that is there. None of them is
    /// expected to wait.
    Straight,
    /// Poll the resolvers for the first time.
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
    /// `None` for those that are in the text.
    late: Vec<Option<LateField<'a>>>,
    late_left: usize,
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
            late_left: 0,
        }
    }

    /// Takes the object as far as it gets.
    fn poll(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
        contexts: &'a [Context<'a>],
    ) -> Poll<ServerResult<Value>> {
        match self.step {
            Step::Straight => {
                self.step = Step::WaitLate;
                self.write_straight(cx, set, contexts)?;
            }
            Step::Start => {
                self.step = Step::Wait;
                self.poll_new(cx, &set.scope)?;
            }
            Step::Wait => self.poll_woken(cx, &set.scope)?,
            Step::WaitLate => self.poll_late(cx, &set.scope)?,
        }
        if self.step == Step::Wait {
            if self.unresolved > 0 && self.held > 0 {
                self.next = 0;
                self.start_held(set);
                self.poll_new(cx, &set.scope)?;
            }
            if self.unresolved > 0 {
                return Poll::Pending;
            }
            self.next = 0;
            self.turns = Turns::new();
            self.write(cx, set)?;
            self.step = Step::WaitLate;
        }
        if self.late_left == 0 {
            Poll::Ready(Ok(self.out.take().unwrap_or_default().finish()))
        } else {
            Poll::Pending
        }
    }

    /// Writes every field, but for those that turn out to have to wait.
    fn write_straight(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
        contexts: &'a [Context<'a>],
    ) -> ServerResult<()> {
        let (plan, scope) = (set.plan, &set.scope);
        let mut contexts = contexts.iter();
        let mut out = text_of(plan);
        for (number, planned) in plan.fields.iter().enumerate() {
            begin_field(planned, number, &mut out);
            let resolver = match planned.source {
                Source::Typename => {
                    out.string(&plan.type_name);
                    continue;
                }
                Source::Now(slot) | Source::Nested(slot) => {
                    let mark = out.mark();
                    if write_held(set.object, planned, slot, scope, &mut out) {
                        continue;
                    }
                    out.rollback(mark);
                    if planned.settled() == Some(true)
                        && let Some(at) = &set.ctx.path_node
                    {
                        match write_nested(set.object, planned, slot, scope, at, &mut out) {
                            Wrote::Done => continue,
                            Wrote::Failed(err) => return Err(*err),
                            Wrote::Waits => out.rollback(mark),
                        }
                    }
                    Resolver::Whole(set.resolve(planned))
                }
                Source::Quick(slot) if !set.is_meta(planned) => {
                    let ctx = scope.context(set.ctx.path_node.as_ref(), planned);
                    write_quick(set.object, planned, slot, scope, &ctx, &mut out)
                        .map_err(|err| *err)?;
                    continue;
                }
                _ => set.resolver(planned, &mut contexts),
            };
            self.start_late(cx, set, resolver, &mut out)?;
        }
        end_object(plan, &mut out);
        note_size(plan, out.len());
        self.out = Some(out);
        if self.late_left > 0 {
            plan.waits.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Writes what a resolver returns, or leaves a place for it.
    fn start_late(
        &mut self,
        cx: &std::task::Context<'_>,
        set: &Set<'a>,
        resolver: Resolver<'a>,
        out: &mut JsonWriter,
    ) -> ServerResult<()> {
        let waker = self.turns.waker(self.late.len(), cx.waker());
        let mut cx = std::task::Context::from_waker(waker);
        if let Some(resolver) = resolver.start(&mut cx, &set.scope, out)? {
            let hole = out.hole();
            self.late.push(Some(LateField { hole, resolver }));
            self.late_left += 1;
        }
        Ok(())
    }

    /// Polls the fields that have a place in the text, and fills it.
    fn poll_late(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<()> {
        let (late, left, out) = (&mut self.late, &mut self.late_left, &mut self.out);
        self.turns.begin(cx.waker());
        self.turns.each(0, late.len(), cx.waker(), |at, cx| {
            if let Some(field) = &mut late[at]
                && let Poll::Ready(value) = field.resolver.poll(cx, scope)?
            {
                if let Some(out) = out {
                    out.fill(field.hole, value);
                }
                late[at] = None;
                *left -= 1;
            }
            Ok(())
        })
    }

    /// Polls the resolvers that were just made.
    fn poll_new(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx, scope);
        }
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if let Slot::New(resolver) = slot {
                let mut cx = std::task::Context::from_waker(self.turns.waker(at, cx.waker()));
                match resolver.poll(&mut cx, scope)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value);
                    }
                    Poll::Pending => {
                        if let Slot::New(resolver) = std::mem::replace(slot, Slot::Held) {
                            *slot = Slot::Waiting(resolver);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Polls the resolvers that wait and may go on.
    fn poll_woken(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx, scope);
        }
        let (slots, unresolved) = (&mut self.slots, &mut self.unresolved);
        self.turns.begin(cx.waker());
        self.turns.each(0, slots.len(), cx.waker(), |at, cx| {
            if let Slot::Waiting(resolver) = &mut slots[at]
                && let Poll::Ready(value) = resolver.poll(cx, scope)?
            {
                *unresolved -= 1;
                slots[at] = Slot::Done(value);
            }
            Ok(())
        })
    }

    /// Polls the resolvers up to the first one that waits.
    fn poll_in_order(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<()> {
        for slot in &mut self.slots {
            if let Slot::New(resolver) | Slot::Waiting(resolver) = slot {
                match resolver.poll(cx, scope)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value);
                    }
                    Poll::Pending => break,
                }
            }
        }
        Ok(())
    }

    /// Makes the slots. `contexts` are those of the plain fields, in order, or
    /// none of them are there: then these fields are resolved like the others.
    fn start(&mut self, set: &Set<'a>, contexts: &'a [Context<'a>]) -> ServerResult<()> {
        let mut contexts = contexts.iter();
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
                Source::Quick(slot) if !set.each && !set.is_meta(planned) => {
                    let ctx = set.context(planned);
                    let mut out = JsonWriter::default();
                    write_quick(set.object, planned, slot, &set.scope, &ctx, &mut out)
                        .map_err(|err| *err)?;
                    Slot::Done(out.finish())
                }
                _ => {
                    self.unresolved += 1;
                    Slot::New(set.resolver(planned, &mut contexts))
                }
            };
            self.slots.push(slot);
        }
        Ok(())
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
            Slot::New(Resolver::Whole(set.resolve(planned)))
        }
    }

    /// Writes the object once the values of its slots are there.
    fn write(&mut self, cx: &std::task::Context<'_>, set: &Set<'a>) -> ServerResult<()> {
        let plan = set.plan;
        let mut out = text_of(plan);
        for (number, planned) in plan.fields.iter().enumerate() {
            begin_field(planned, number, &mut out);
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
                        let resolver = Resolver::Whole(set.resolve(planned));
                        self.start_late(cx, set, resolver, &mut out)?;
                    }
                }
            }
        }
        end_object(plan, &mut out);
        note_size(plan, out.len());
        self.out = Some(out);
        Ok(())
    }

    /// Whether [`Fields::start`] made a slot for the field.
    fn has_slot(set: &Set<'a>, planned: &PlannedField) -> bool {
        match planned.source {
            Source::Typename => false,
            Source::Now(_) => set.each,
            _ => true,
        }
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
    fn context(&self, planned: &'a PlannedField) -> Context<'a> {
        self.scope.context(self.ctx.path_node.as_ref(), planned)
    }

    /// Whether the field may be one that every schema has.
    fn is_meta(&self, planned: &PlannedField) -> bool {
        self.way.query_root && planned.field.node.name.node.starts_with('_')
    }

    /// The resolver of a field that has one. `contexts` are those of the plain
    /// fields, in order. When there are none, these are resolved like others.
    fn resolver(
        &self,
        planned: &'a PlannedField,
        contexts: &mut std::slice::Iter<'a, Context<'a>>,
    ) -> Resolver<'a> {
        if let Source::Call(slot) | Source::Ready(slot) = planned.source
            && planned.is_plain()
            && !self.is_meta(planned)
            && let Some(ctx) = contexts.next()
            && let Some(part) = part_of(self.object, planned)
        {
            let nullable = planned.nullable;
            return Resolver::Plain(part, slot, Plain { ctx, nullable });
        }
        Resolver::Whole(self.resolve(planned))
    }

    /// The future that does all there is to do for a field.
    fn resolve(&self, planned: &'a PlannedField) -> FieldFuture<'a> {
        resolve_field(self.object, planned, self.way, self.context(planned))
    }

    fn write_held(&self, planned: &PlannedField, slot: u16, out: &mut JsonWriter) -> bool {
        write_held(self.object, planned, slot, &self.scope, out)
    }
}

/// Writes a field that the object holds, unless something in it has to wait.
#[inline(always)]
pub(super) fn write_held(
    object: &dyn ContainerType,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    let Some(part) = part_of(object, planned) else {
        return false;
    };
    write_now(part.held(slot), scope, &planned.field, out)
}

/// Calls the resolver of a [`Source::Quick`] field, and writes what it returns.
/// An error comes with its path. It is reported here if the field may be `null`.
#[inline(always)]
pub(super) fn write_quick(
    object: &dyn ContainerType,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    // Neither this nor something to wait for happens to the objects the macros make.
    let Some(part) = part_of(object, planned) else {
        return finish_quick(None, planned, scope, ctx, out);
    };
    let call = part.call(slot, ctx);
    // Most are written from where they are. Moving one takes longer than that.
    if let Some(view) = call.view()
        && write_leaf(view, scope, out)
    {
        std::mem::forget(call);
        return Ok(());
    }
    finish_quick(Some(call), planned, scope, ctx, out)
}

/// Writes what such a resolver returned, when that is no plain value.
#[inline(never)]
fn finish_quick(
    call: Option<Call<'_>>,
    planned: &PlannedField,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let mark = out.mark();
    match write_call(call, scope, ctx, out) {
        Err(err) if planned.nullable => {
            out.rollback(mark);
            out.null();
            ctx.add_error(*err);
            Ok(())
        }
        result => result,
    }
}

fn write_call(
    call: Option<Call<'_>>,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    if let Some(Kind::Text(text)) = call.as_ref().and_then(Call::view).map(|view| &view.kind) {
        out.string(text);
        return Ok(());
    }
    let Some(call) = call else {
        return Err(Box::new(no_value(ctx)));
    };
    let returned = match call.start(ctx) {
        Ok(Started::Returned(Ok(returned))) => returned,
        Ok(Started::Returned(Err(err))) => return Err(Box::new(resolver_error(ctx, err))),
        Ok(Started::Waits(_)) => return Err(Box::new(no_value(ctx))),
        Err(err) => return Err(Box::new(err)),
    };
    let mark = out.mark();
    match write_view(&returned.0, scope, None, ctx.item, out) {
        Wrote::Done => Ok(()),
        Wrote::Failed(err) => Err(err),
        Wrote::Waits => {
            out.rollback(mark);
            out.put(settle(returned, ctx)?);
            Ok(())
        }
    }
}

/// Resolves something without selections, in which nothing can wait. It only
/// comes to this when there is an error in it.
#[cold]
fn settle(returned: Returned<'_>, ctx: &Context<'_>) -> Result<Value, Box<ServerError>> {
    let mut future = Box::pin(finish(returned, ctx, None));
    let polled = future
        .as_mut()
        .poll(&mut std::task::Context::from_waker(Waker::noop()));
    match polled {
        Poll::Ready(result) => result.map_err(|err| Box::new(ctx.complete_error_path(err))),
        Poll::Pending => Err(Box::new(no_value(ctx))),
    }
}

#[cold]
fn no_value(ctx: &Context<'_>) -> ServerError {
    ctx.set_error_path(ServerError::coded(
        ErrorCode::InternalServerError,
        "The resolver did not return a value.",
        Some(ctx.item.pos),
    ))
}

/// The text of an object, with room for about what the last one took.
fn text_of(plan: &Plan) -> JsonWriter {
    // A key asks for more room than it takes.
    JsonWriter::with_capacity(plan.size.load(Ordering::Relaxed) + Key::ROOM)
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

/// Writes the key of the field with this number in the object, and what is
/// before it: a comma, or the brace that opens the object.
#[inline]
pub(super) fn begin_field(planned: &PlannedField, number: usize, out: &mut JsonWriter) {
    out.key(&planned.key, number == 0);
}

/// Closes the object once its fields are there.
#[inline]
pub(super) fn end_object(plan: &Plan, out: &mut JsonWriter) {
    out.raw(if plan.fields.is_empty() { "{}" } else { "}" });
}

/// Writes a whole object if none of its fields has to wait. `at` is its path,
/// see [`write_view`].
pub(super) fn write_object_now(
    object: &dyn ContainerType,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    // An error is reported by the resolver that then runs instead.
    let Ok(plan) = scope.plan(&field.node.selection_set.node, object) else {
        return Wrote::Waits;
    };
    if !plan.immediate.load(Ordering::Relaxed) {
        return match at {
            // Once a resolver was called there is no way back, so this is only
            // for objects in which nothing has to wait.
            Some(at) if plan.settled() == Some(true) => write_calls(object, plan, scope, at, out),
            _ => Wrote::Waits,
        };
    }
    for (number, planned) in plan.fields.iter().enumerate() {
        begin_field(planned, number, out);
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) | Source::Nested(slot)
                if write_held(object, planned, slot, scope, out) => {}
            _ => {
                plan.immediate.store(false, Ordering::Relaxed);
                return Wrote::Waits;
            }
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// The same for an object with resolvers to call, in it or in an object that it
/// has.
fn write_calls(
    object: &dyn ContainerType,
    plan: &Plan,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let Some(first) = plan.fields.first() else {
        end_object(plan, out);
        return Wrote::Done;
    };
    // One for all of the fields without selections. Only the field is another
    // one each time.
    let mut ctx = scope.context(Some(at), first);
    for (number, planned) in plan.fields.iter().enumerate() {
        begin_field(planned, number, out);
        let wrote = match planned.source {
            Source::Typename => {
                out.string(&plan.type_name);
                continue;
            }
            Source::Now(slot) | Source::Nested(slot) => {
                let mark = out.mark();
                if write_held(object, planned, slot, scope, out) {
                    continue;
                }
                out.rollback(mark);
                write_nested(object, planned, slot, scope, at, out)
            }
            Source::Quick(slot) => {
                ctx.item = &planned.field;
                ctx.path_node = Some(field_path(Some(at), planned));
                match write_quick(object, planned, slot, scope, &ctx, out) {
                    Ok(()) => continue,
                    Err(err) => Wrote::Failed(err),
                }
            }
            Source::Ready(slot) => write_ready(object, planned, slot, scope, at, out),
            _ => Wrote::Waits,
        };
        match wrote {
            Wrote::Done => {}
            Wrote::Failed(err) => return Wrote::Failed(err),
            Wrote::Waits => {
                forget_errors(scope, &ctx, at);
                return Wrote::Waits;
            }
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// Writes a field that the object holds, with objects in it that have resolvers.
fn write_nested(
    object: &dyn ContainerType,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let ctx = scope.context(Some(at), planned);
    match part_of(object, planned) {
        Some(part) => write_settled(Returned::view(part.held(slot)), planned, scope, &ctx, out),
        None => write_error(no_value(&ctx), planned, &ctx, out),
    }
}

/// Calls the resolver of a [`Source::Ready`] field, and writes what it returns.
fn write_ready(
    object: &dyn ContainerType,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let ctx = scope.context(Some(at), planned);
    let started = part_of(object, planned).map(|part| part.call(slot, &ctx).start(&ctx));
    let err = match started {
        Some(Ok(Started::Returned(Ok(returned)))) => {
            return write_settled(returned, planned, scope, &ctx, out);
        }
        Some(Ok(Started::Returned(Err(err)))) => resolver_error(&ctx, err),
        Some(Err(err)) => err,
        // Neither happens to the objects the macros make.
        Some(Ok(Started::Waits(_))) | None => no_value(&ctx),
    };
    write_error(err, planned, &ctx, out)
}

/// Writes a value in which nothing has to wait.
fn write_settled(
    returned: Returned<'_>,
    planned: &PlannedField,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let mark = out.mark();
    match write_returned(&returned, scope, ctx, out) {
        Ok(None) => Wrote::Done,
        Ok(Some(rest)) => write_rest(returned, rest, mark, planned.nullable, ctx, out),
        Err(err) => {
            out.rollback(mark);
            write_error(*err, planned, ctx, out)
        }
    }
}

/// Resolves the rest of such a value, when there is an error in it that has to
/// be reported.
///
/// If something in it waits after all, then a type whose [`OutputType`] is not
/// from the macros gave an object that the schema does not tell of. The object
/// around it is resolved again then.
///
/// [`OutputType`]: crate::OutputType
#[cold]
#[inline(never)]
fn write_rest(
    returned: Returned<'_>,
    rest: Rest,
    mark: Mark,
    nullable: bool,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let mut future = match rest {
        Rest::Whole => {
            out.rollback(mark);
            finish_field(returned, ctx, nullable)
        }
        Rest::Items(items) => {
            let begun = Begun {
                out: out.split_off(mark),
                items,
            };
            finish_list(returned, begun, ctx, nullable)
        }
    };
    let mut cx = std::task::Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(Ok(value)) => {
            out.put(value.unwrap_or_default());
            Wrote::Done
        }
        Poll::Ready(Err(err)) => Wrote::Failed(Box::new(err)),
        Poll::Pending => Wrote::Waits,
    }
}

#[cold]
#[inline(never)]
fn write_error(
    err: ServerError,
    planned: &PlannedField,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    match failed(ctx, planned.nullable, err) {
        Ok(value) => {
            out.put(value);
            Wrote::Done
        }
        Err(err) => Wrote::Failed(Box::new(err)),
    }
}

/// Takes back the errors in the object at `at`, which is resolved again.
#[cold]
#[inline(never)]
fn forget_errors(scope: &WriteScope<'_>, ctx: &Context<'_>, at: &QueryPathNode<'_>) {
    let at = ContextBase {
        path_node: Some(*at),
        ..ctx.clone()
    };
    let at = at.set_error_path(ServerError::new("", None));
    scope.retain_errors(|err| !err.path().starts_with(at.path()));
}
