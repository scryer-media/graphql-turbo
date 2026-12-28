// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering},
    task::{Poll, Waker, ready},
};

use graphql_turbo_value::{Key, Mark, Mixed, MixedRow, Narrow, NarrowRow};

use crate::{
    Context, ContextSelectionSet, Error, ErrorCode, JsonWriter, Positioned, QueryPathNode,
    ServerError, ServerResult, Value,
    parser::types::{
        Field,
        plan::{
            IMMEDIATE, IMMEDIATE_CHECKED, IMMEDIATE_MIXED, IMMEDIATE_NUMBERS, NOT_IMMEDIATE, Plan,
            PlannedField, Source,
        },
    },
    resolver_utils::{
        WriteScope,
        container::{
            ContainerType, FieldFuture, ObjectRef, Way, failed, finish, finish_field, finish_list,
            part_of, resolve_field,
        },
        layout::{HeldObject, Reader},
        list::{Begun, begin_items},
        output::{Call, Kind, Returned, Started, View, Waiting, resolver_error},
        pinned::{Lender, Row, TOGETHER_ALL, Together},
        plan::field_path,
        rows::may_batch,
        turns::{BLOCK, Turns},
        value::{Wrote, short, write_leaf, write_now, write_view},
    },
    spent::{Ahead, Kept, Noted, Spent},
    types::introspection_only,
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
/// Resolvers run first, and there is no text before one of their values is there.
/// Until then an object that waits is no more than their futures. What they give
/// goes straight into the text if that is as far, which it mostly is.
pub(crate) async fn resolve_object<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    object: ObjectRef<'a>,
    root: Option<Root>,
) -> ServerResult<Value> {
    let parallel = root != Some(Root::Mutation) && !object.table().serial;
    let plan = WriteScope::new(ctx).plan(&ctx.item.node, object)?;
    let hooks = ctx.query_env.extensions.has_resolve_hooks() && has_told(ctx, plan);
    let closed = root.is_some() && introspection_only(ctx.schema_env, ctx.query_env);
    let every = !parallel || closed;
    let set = Set {
        way: Way {
            type_name: &plan.type_name,
            hooks,
            closed,
        },
        each: every || hooks,
        every,
        waiting: AtomicU32::new(0),
        // Not kept beside, where the future would have room for it twice.
        scope: WriteScope::new(ctx),
        plan,
        ctx,
        object,
    };
    let straight = !set.each && !plan.waits.load(Ordering::Relaxed);
    let listed = if set.each || plan.plain == 1 {
        0
    } else {
        plan.plain
    };
    let rows = Row::<Context<'a>>::bytes(listed);
    // The resolvers of plain fields borrow these. An object has one most often.
    let (one, many);
    let mut fields = Fields::new(parallel);
    fields.together = if straight {
        Together::beside(rows, Ahead::NONE)
    } else {
        let slots = Row::<Slot<'a>>::bytes(set.slots());
        Together::beside(rows + slots, room_of(&plan.futures, set.scope.spent()))
    };
    let contexts = if set.each || plan.plain == 0 {
        &[]
    } else {
        let mut contexts = plan
            .fields
            .iter()
            .filter(|planned| planned.is_plain())
            .map(|planned| set.context(planned));
        if plan.plain == 1 {
            one = contexts.next();
            one.as_slice()
        } else {
            let mut list = fields.together.row(plan.plain);
            contexts.for_each(|ctx| list.push(ctx));
            many = list;
            &*many
        }
    };
    if straight {
        fields.step = Step::Straight;
    }
    poll_fn(|cx| fields.poll(cx, &set, contexts)).await
}

/// Whether extensions are told of a field of an object, or of what is in one. Without
/// such a field it is resolved as if there were no extensions.
#[inline(never)]
fn has_told(ctx: &ContextSelectionSet<'_>, plan: &Plan) -> bool {
    let scope = &WriteScope::new(ctx);
    let mut fields = plan.fields.iter();
    fields.any(|planned| is_told(scope, &plan.type_name, planned))
}

/// Whether extensions are told of the field, or may be of what is in it. Out of line,
/// as few requests have any that want to be.
#[inline(never)]
fn is_told(scope: &WriteScope<'_>, type_name: &str, planned: &PlannedField) -> bool {
    planned.source != Source::Typename
        && (!planned.field.node.selection_set.node.items.is_empty()
            || scope.tells(type_name, planned))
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
    /// comes before it. An object that only holds its fields has none.
    Plain(&'a dyn ContainerType, u16, Plain<'a>),
    /// It was called, and has not returned.
    Called(Waiting<'a>, Plain<'a>),
    /// All there is to do for the field.
    Whole(FieldFuture<'a>),
}

impl<'a> Resolver<'a> {
    /// Polls it for the first time, and writes the value if it is there. Gives what
    /// is left if it has to wait. [`poll_left`] is to be called for that.
    fn start(
        mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
        out: &mut JsonWriter,
    ) -> ServerResult<Option<Self>> {
        match self {
            Self::Plain(object, slot, plain) => {
                return start_plain(object, slot, plain, cx, scope, out);
            }
            Self::Whole(_) => return Ok(Some(self)),
            Self::Called(..) => {}
        }
        match self.poll_came(cx, None)? {
            Poll::Ready(came) => came.write(scope, out),
            Poll::Pending => Ok(Some(self)),
        }
    }

    /// Polls it until there is a value.
    fn poll(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> Poll<ServerResult<Value>> {
        if let Self::Whole(future) = self {
            // Not in `poll_came`, whose frame would be on the stack for all that is in it.
            return future.as_mut().poll(cx).map_ok(Option::unwrap_or_default);
        }
        match ready!(self.poll_came(cx, None))?.keep(cx, scope)? {
            Ok(value) => Poll::Ready(Ok(value)),
            Err(left) => {
                *self = left;
                Poll::Pending
            }
        }
    }

    /// Polls what it waits for now. It is not to be polled after something came.
    /// A new future may go to `together`.
    fn poll_came(
        &mut self,
        cx: &mut std::task::Context<'_>,
        together: Option<(&mut Together, Lender<'_>)>,
    ) -> Poll<ServerResult<Came<'a>>> {
        Poll::Ready(Ok(match self {
            Self::Plain(object, slot, plain) => {
                let plain = *plain;
                match call_plain(*object, *slot, plain, cx, together)? {
                    Ok(came) => came,
                    Err(future) => {
                        *self = Self::Called(future, plain);
                        return Poll::Pending;
                    }
                }
            }
            Self::Called(future, plain) => {
                Came::Returned(ready!(Pin::new(future).poll(cx)), *plain)
            }
            Self::Whole(future) => {
                Came::Value(ready!(future.as_mut().poll(cx))?.unwrap_or_default())
            }
        }))
    }
}

/// Calls the resolver of a plain field, and polls it once. Gives its future if it
/// has to wait.
#[inline(always)]
fn call_plain<'a>(
    object: &'a dyn ContainerType,
    slot: u16,
    plain: Plain<'a>,
    cx: &mut std::task::Context<'_>,
    together: Option<(&mut Together, Lender<'_>)>,
) -> ServerResult<Result<Came<'a>, Waiting<'a>>> {
    let mut call = match together {
        Some((together, lender)) => together.lend(lender, || object.call(slot, plain.ctx)),
        None => object.call(slot, plain.ctx),
    };
    // It is polled where it is, and only moved if it has to wait.
    if let Some(future) = call.waiting() {
        return Ok(match Pin::new(future).poll(cx) {
            Poll::Ready(result) => Ok(Came::Returned(result, plain)),
            Poll::Pending => match call.into_waiting() {
                Some(future) => Err(future),
                None => Ok(Came::Value(Value::Null)),
            },
        });
    }
    Ok(Ok(match call.start(plain.ctx) {
        Ok(Started::Returned(result)) => Came::Returned(result, plain),
        Ok(Started::Waits(future)) => return Ok(Err(future)),
        Err(err) => Came::Value(failed(plain.ctx, plain.nullable, err)?),
    }))
}

/// Polls what is left of a field for the first time, and writes its value if it is
/// there. That is after the functions which made it returned: what is in it may be
/// as deep as the query, and all that called it stays on the stack.
#[inline]
fn poll_left<'a>(
    mut left: Option<Resolver<'a>>,
    cx: &mut std::task::Context<'_>,
    out: &mut JsonWriter,
) -> ServerResult<Option<Resolver<'a>>> {
    if let Some(Resolver::Whole(future)) = &mut left
        && let Poll::Ready(value) = future.as_mut().poll(cx)
    {
        out.put(value?.unwrap_or_default());
        return Ok(None);
    }
    Ok(left)
}

/// What a resolver gave.
enum Came<'a> {
    /// It returned this, and something in it may have to wait.
    Returned(Result<Returned<'a>, Error>, Plain<'a>),
    Value(Value),
}

impl<'a> Came<'a> {
    /// Writes it. If something in it has to wait, this gives what resolves it, for
    /// [`poll_left`].
    fn write(
        self,
        scope: &WriteScope<'_>,
        out: &mut JsonWriter,
    ) -> ServerResult<Option<Resolver<'a>>> {
        match self {
            Self::Returned(Ok(returned), _) if write_leaf(&returned.0, scope, out) => {
                // There is nothing in it to drop, see `write_now`.
                std::mem::forget(returned);
                Ok(None)
            }
            Self::Returned(result, plain) => write_result(result, plain, scope, out),
            Self::Value(value) => {
                out.put(value);
                Ok(None)
            }
        }
    }

    /// Whether it was returned for a field without selections.
    fn is_leaf(&self) -> bool {
        match self {
            Self::Returned(_, plain) => plain.ctx.item.node.selection_set.node.items.is_empty(),
            Self::Value(_) => false,
        }
    }

    /// Its value, or what resolves it if something in it has to wait.
    fn keep(
        self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<Result<Value, Resolver<'a>>> {
        let (result, plain) = match self {
            Self::Returned(result, plain) => (result, plain),
            Self::Value(value) => return Ok(Ok(value)),
        };
        let Plain { ctx, nullable } = plain;
        let returned = match result {
            Ok(returned) => returned,
            Err(err) => return failed(ctx, nullable, resolver_error(ctx, err)).map(Ok),
        };
        let returned = match returned.into_value() {
            Ok(value) => return Ok(Ok(value)),
            Err(returned) => returned,
        };
        // A list of scalars, most likely.
        if ctx.item.node.selection_set.node.items.is_empty() {
            let mut out = JsonWriter::default();
            if let Wrote::Done = write_view(&returned.0, scope, None, ctx.item, &mut out) {
                return scope.finish(out).map(Ok);
            }
        }
        let mut future = finish_field(returned, ctx, nullable);
        Ok(match future.as_mut().poll(cx)? {
            Poll::Ready(value) => Ok(value.unwrap_or_default()),
            Poll::Pending => Err(Resolver::Whole(future)),
        })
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
            Poll::Ready(result) => return write_result(result, plain, scope, out),
        }
    }
    match call.start(plain.ctx) {
        Ok(Started::Returned(result)) => write_result(result, plain, scope, out),
        Ok(Started::Waits(future)) => Ok(Some(Resolver::Called(future, plain))),
        Err(err) => write_failed(plain, err, out),
    }
}

/// Writes what became of a resolver. If something in it has to wait, this gives
/// what resolves it, for [`poll_left`].
#[inline(never)]
fn write_result<'a>(
    result: Result<Returned<'a>, Error>,
    plain: Plain<'a>,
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
            Ok(Some(Resolver::Whole(finish_field(
                returned,
                ctx,
                plain.nullable,
            ))))
        }
        Ok(Some(Rest::Items(items))) => {
            let begun = Begun {
                out: out.split_off(mark),
                items,
            };
            let future = finish_list(returned, begun, ctx, plain.nullable);
            Ok(Some(Resolver::Whole(future)))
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

/// Writes a plain value that has something to drop.
#[inline(never)]
fn write_kept(view: &View<'_>, scope: &WriteScope<'_>, out: &mut JsonWriter) -> bool {
    match &view.kind {
        Kind::Text(value) => out.string(value),
        Kind::Value(value) if view.nullable || !matches!(**value, Value::Null) => out.value(value),
        Kind::Owned(output) => {
            let inner = output.get().viewed();
            let nullable = view.nullable || inner.nullable;
            let view = View { nullable, ..inner };
            return write_leaf(&view, scope, out)
                || (!matches!(view.kind, Kind::Owned(_)) && write_kept(&view, scope, out));
        }
        _ => return false,
    }
    true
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
                ctx.add_error_for_null(*err)?;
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
    /// Its resolver is not done.
    Open(Resolver<'a>, Turn),
    /// Its value is there.
    Done(Value, Noted),
    /// It is in the text beside, from one place to the other.
    Beside(Mark, Mark),
    /// The object holds it, and it is written with the rest unless something in
    /// it has to wait.
    Held,
    /// It is in the text.
    Written,
}

/// What [`Fields::write_next`] did.
enum Next {
    /// It wrote a value that has nothing to drop.
    Plain,
    /// It wrote any other.
    Kept,
    Not,
}

/// Whether a resolver was polled already.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    First,
    Later,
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
    slots: Row<Slot<'a>>,
    /// How many slots are `Open`.
    unresolved: usize,
    /// How many slots are `Held`.
    held: u32,
    /// How many fields are in the text.
    written: usize,
    /// How many of these have a slot, which is the number of the next one.
    next: usize,
    /// Whether the text is not to go on before all of the slots have a value: the
    /// next field is one that the object holds, and something in it has to wait.
    stopped: bool,
    turns: Turns,
    /// The text, once there is something in it that had to be resolved.
    out: Option<JsonWriter>,
    /// The fields that were there at once, next to some that have to wait.
    beside: Option<JsonWriter>,
    /// The futures of the slots.
    together: Together,
    /// `None` for those that are in the text.
    late: Vec<Option<LateField<'a>>>,
    late_left: u32,
    /// The values in the slots.
    kept: Kept,
}

impl<'a> Fields<'a> {
    const fn new(parallel: bool) -> Self {
        Fields {
            step: Step::Start,
            parallel,
            slots: Row::new(),
            unresolved: 0,
            held: 0,
            written: 0,
            next: 0,
            stopped: false,
            turns: Turns::new(),
            out: None,
            late: Vec::new(),
            late_left: 0,
            beside: None,
            kept: Kept::new(),
            together: Together::beside(0, Ahead::NONE),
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
                Lender::with(|lender| self.start(lender, cx, set, contexts))?;
                // The next object may begin before this one is there.
                note_futures(&set.plan.futures, self.together.wanted());
                if let Some(beside) = &self.beside {
                    note_text(&set.plan.beside, beside.len());
                }
            }
            Step::Wait => self.poll_woken(cx, set)?,
            Step::WaitLate => self.poll_late(cx, &set.scope)?,
        }
        if self.step == Step::Wait {
            if self.unresolved > 0 && self.held > 0 {
                self.start_held(set);
                self.poll_new(cx, set)?;
            }
            if self.unresolved > 0 {
                // Of those that run one after the other only one was begun.
                if self.parallel {
                    set.count_waiting(self.unresolved);
                }
                self.check_kept(set)?;
                return Poll::Pending;
            }
            self.turns = Turns::new();
            self.write_rest(cx, set)?;
            self.step = Step::WaitLate;
        }
        if self.late_left == 0 {
            Poll::Ready(self.finish(set))
        } else {
            set.count_waiting(self.late_left as usize);
            self.check_kept(set)?;
            Poll::Pending
        }
    }

    /// Notes the text there is so far, as it is kept.
    #[inline]
    fn check_kept(&mut self, set: &Set<'a>) -> ServerResult<()> {
        if let Some(out) = &mut self.out {
            // A field that is late may be shorter than its place, which is a null.
            let places = Value::Null.json_len() * self.late_left as usize;
            set.scope.check_kept(out, places).map_err(|err| *err)?;
        }
        if let Some(beside) = &mut self.beside {
            set.scope.check_kept(beside, 0).map_err(|err| *err)?;
        }
        Ok(())
    }

    /// The text of the object once all of it is there.
    #[inline]
    fn finish(&mut self, set: &Set<'a>) -> ServerResult<Value> {
        let out = self.out.take().unwrap_or_default();
        // All of it was copied.
        if let Some(beside) = self.beside.take() {
            beside.keep_memory();
        }
        set.scope.finish(out)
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
        let mut out = text_of(plan, scope.spent());
        for planned in &plan.fields {
            if plan.is_checked {
                scope.check(&mut out).map_err(|err| *err)?;
            }
            if let Some(resolver) = set.write_or_start(planned, &mut contexts, &mut out)? {
                self.start_late(cx, set, resolver, &mut out)?;
            }
        }
        end_object(plan, &mut out);
        let around = if set.ctx.path_node.is_none() {
            AROUND
        } else {
            0
        };
        note_size(plan, out.len() + around);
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
        let left = resolver.start(&mut cx, &set.scope, out)?;
        if left.is_none() {
            return Ok(());
        }
        if let Some(resolver) = poll_left(left, &mut cx, out)? {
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
            let Some(field) = &mut late[at] else {
                return Ok(false);
            };
            let Poll::Ready(value) = field.resolver.poll(cx, scope)? else {
                return Ok(true);
            };
            if let Some(out) = out {
                out.fill(field.hole, value);
                scope.check(out).map_err(|err| *err)?;
            }
            late[at] = None;
            *left -= 1;
            Ok(false)
        })
    }

    /// Polls the resolvers that were just made.
    fn poll_new(&mut self, cx: &mut std::task::Context<'_>, set: &Set<'a>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx, set);
        }
        let mut turns = std::mem::take(&mut self.turns);
        for at in 0..self.slots.len() {
            if let Slot::Open(_, Turn::First) = self.slots[at] {
                let mut cx = std::task::Context::from_waker(turns.waker(at, cx.waker()));
                self.poll_slot(at, &mut cx, set)?;
            }
        }
        self.turns = turns;
        Ok(())
    }

    /// Polls the resolvers that wait and may go on.
    fn poll_woken(&mut self, cx: &mut std::task::Context<'_>, set: &Set<'a>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx, set);
        }
        let mut turns = std::mem::take(&mut self.turns);
        turns.begin(cx.waker());
        let from = if turns.is_task() {
            self.poll_run(cx, set)?
        } else {
            0
        };
        if from < self.slots.len() {
            turns.each(from, self.slots.len(), cx.waker(), |at, cx| {
                self.poll_slot(at, cx, set).map(|is_done| !is_done)
            })?;
        }
        self.turns = turns;
        Ok(())
    }

    /// Polls resolvers for as long as each is that of the next field and gives a plain
    /// value, which is what most do. Says which slot is the first that was not polled.
    ///
    /// It keeps to the first block of slots, and is for when their waker is that of the
    /// task: then it is always their turn.
    fn poll_run(&mut self, cx: &mut std::task::Context<'_>, set: &Set<'a>) -> ServerResult<usize> {
        if self.stopped {
            return Ok(0);
        }
        let from = self.next;
        let len = self.slots.len().min(BLOCK);
        for at in from..len {
            let Slot::Open(Resolver::Called(future, plain), _) = &mut self.slots[at] else {
                return Ok(at);
            };
            let Poll::Ready(result) = Pin::new(future).poll(cx) else {
                return Ok(at + 1);
            };
            let plain = *plain;
            match self.write_next(at, &result, set)? {
                // See `write_now`.
                Next::Plain => std::mem::forget(result),
                Next::Kept => {}
                Next::Not => {
                    self.take_in(at, Came::Returned(result, plain), cx, set)?;
                    return Ok(at + 1);
                }
            }
        }
        Ok(from.max(len))
    }

    /// Writes what the resolver of a slot returned, if it is a plain value, and that of
    /// the next field that needs one.
    #[inline]
    fn write_next(
        &mut self,
        at: usize,
        result: &Result<Returned<'a>, Error>,
        set: &Set<'a>,
    ) -> ServerResult<Next> {
        if at != self.next || self.stopped {
            return Ok(Next::Not);
        }
        // There is no text before there is a value for it.
        let out = self
            .out
            .get_or_insert_with(|| text_of(set.plan, set.scope.spent()));
        if let Ok(returned) = result
            && let Some(planned) = set.next_with_slot(&mut self.written, out)
        {
            let mark = out.mark();
            begin_field(planned, out);
            let next = if write_leaf(&returned.0, &set.scope, out) {
                Next::Plain
            } else if write_kept(&returned.0, &set.scope, out) {
                Next::Kept
            } else {
                out.rollback(mark);
                return Ok(Next::Not);
            };
            set.scope.check(out).map_err(|err| *err)?;
            self.slots[at] = Slot::Written;
            self.unresolved -= 1;
            self.next += 1;
            self.written += 1;
            return Ok(next);
        }
        Ok(Next::Not)
    }

    /// Polls the resolvers up to the first one that waits.
    fn poll_in_order(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> ServerResult<()> {
        for at in 0..self.slots.len() {
            if !self.poll_slot(at, cx, set)? {
                break;
            }
        }
        Ok(())
    }

    /// Polls the resolver in a slot, if there is one. `false` if it has to wait.
    ///
    /// What it gives goes into the text if every field before it is there. If not,
    /// its value is kept until they are.
    fn poll_slot(
        &mut self,
        at: usize,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> ServerResult<bool> {
        let Slot::Open(resolver, turn) = &mut self.slots[at] else {
            return Ok(true);
        };
        // This is polled here, as what is in it may be as deep as the query: no more
        // than needed is to be on the stack below it.
        let Resolver::Whole(future) = resolver else {
            return self.poll_plain(at, cx, set);
        };
        let Poll::Ready(value) = future.as_mut().poll(cx) else {
            *turn = Turn::Later;
            return Ok(false);
        };
        self.take_in(at, Came::Value(value?.unwrap_or_default()), cx, set)
    }

    /// [`Fields::poll_slot`] for a field that has nothing but a resolver.
    #[inline]
    fn poll_plain(
        &mut self,
        at: usize,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> ServerResult<bool> {
        let Slot::Open(resolver, turn) = &mut self.slots[at] else {
            return Ok(true);
        };
        let came = if let Resolver::Called(future, plain) = resolver {
            let Poll::Ready(result) = Pin::new(future).poll(cx) else {
                return Ok(false);
            };
            let plain = *plain;
            // Most often it is the next one, with a plain value.
            match self.write_next(at, &result, set)? {
                Next::Plain => {
                    std::mem::forget(result);
                    return Ok(true);
                }
                Next::Kept => return Ok(true),
                Next::Not => Came::Returned(result, plain),
            }
        } else {
            let together = &mut self.together;
            let came =
                Lender::with(|lender| resolver.poll_came(cx, Some((&mut *together, lender))));
            let Poll::Ready(came) = came? else {
                *turn = Turn::Later;
                return Ok(false);
            };
            came
        };
        self.take_in(at, came, cx, set)
    }

    /// Puts what the resolver of a slot gave where it belongs. `false` if something
    /// in it has to wait.
    #[inline(never)]
    fn take_in(
        &mut self,
        at: usize,
        came: Came<'a>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> ServerResult<bool> {
        let left = if self.write_until(at, set) {
            self.write_came(came, cx, set)?
        } else if came.is_leaf() {
            let out = beside(&mut self.beside, set.plan, set.scope.spent());
            let from = out.mark();
            let left = poll_left(came.write(&set.scope, out)?, cx, out)?;
            if left.is_none() {
                set.scope.check(out).map_err(|err| *err)?;
                self.slots[at] = Slot::Beside(from, out.mark());
                self.unresolved -= 1;
                return Ok(true);
            }
            out.rollback(from);
            left
        } else {
            match came.keep(cx, &set.scope)? {
                Ok(value) => {
                    let noted = self.kept.add(&value, &set.scope).map_err(|err| *err)?;
                    self.slots[at] = Slot::Done(value, noted);
                    self.unresolved -= 1;
                    return Ok(true);
                }
                Err(left) => Some(left),
            }
        };
        if let Some(left) = left {
            self.slots[at] = Slot::Open(left, Turn::Later);
            return Ok(false);
        }
        self.slots[at] = Slot::Written;
        self.unresolved -= 1;
        self.next += 1;
        self.written += 1;
        Ok(true)
    }

    /// Writes the fields before the one with this slot. `false` if one of them is
    /// not there yet.
    fn write_until(&mut self, at: usize, set: &Set<'a>) -> bool {
        // Without a value to write there must not be a text either: an object
        // that waits for all of its fields is no more than their futures.
        if self.stopped || (at != self.next && matches!(self.slots[self.next], Slot::Open(..))) {
            return false;
        }
        let mut out = self
            .out
            .take()
            .unwrap_or_else(|| text_of(set.plan, set.scope.spent()));
        while let Some(planned) = set.plan.fields.get(self.written) {
            if at == self.next && Self::has_slot(set, planned) {
                self.out = Some(out);
                return true;
            }
            let mark = out.mark();
            begin_field(planned, &mut out);
            match self.write_field(set, planned, &mut out) {
                Some(true) => {}
                Some(false) => {
                    self.stopped = true;
                    out.rollback(mark);
                    break;
                }
                None => {
                    out.rollback(mark);
                    break;
                }
            }
        }
        self.keep_text(out);
        false
    }

    /// Writes the value of the next field, after its key. `None` if its resolver
    /// is not done, and `false` if the object holds it and it has to wait.
    #[inline]
    fn write_field(
        &mut self,
        set: &Set<'a>,
        planned: &PlannedField,
        out: &mut JsonWriter,
    ) -> Option<bool> {
        if Self::has_slot(set, planned) {
            let slot = &mut self.slots[self.next];
            match slot {
                Slot::Done(value, _) => {
                    let noted = self.kept.take(value);
                    out.put(std::mem::take(value));
                    out.add_charged(noted);
                    *slot = Slot::Written;
                }
                Slot::Beside(from, to) => {
                    if let Some(beside) = &mut self.beside {
                        out.copy(beside, *from, *to);
                    }
                    *slot = Slot::Written;
                }
                Slot::Held => {
                    if !set.write_held_field(planned, out) {
                        return Some(false);
                    }
                    *slot = Slot::Written;
                    self.held -= 1;
                }
                _ => return None,
            }
            self.next += 1;
        } else if let Source::Typename = planned.source {
            out.string(&set.plan.type_name);
        } else if !set.write_held_field(planned, out) {
            return Some(false);
        }
        self.written += 1;
        Some(true)
    }

    /// Writes what the resolver of the next field gave.
    fn write_came(
        &mut self,
        came: Came<'a>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
    ) -> ServerResult<Option<Resolver<'a>>> {
        let (Some(mut out), Some(planned)) = (self.out.take(), set.plan.fields.get(self.written))
        else {
            return Ok(None);
        };
        let mark = out.mark();
        begin_field(planned, &mut out);
        let left = poll_left(came.write(&set.scope, &mut out)?, cx, &mut out)?;
        if left.is_none() {
            set.scope.check(&mut out).map_err(|err| *err)?;
            self.out = Some(out);
        } else {
            out.rollback(mark);
            self.keep_text(out);
        }
        Ok(left)
    }

    /// Keeps the text for later, unless nothing in it had to be resolved.
    fn keep_text(&mut self, out: JsonWriter) {
        if self.next == 0 {
            self.written = 0;
        } else {
            self.out = Some(out);
        }
    }

    /// Makes the slots, and polls their resolvers for the first time. `contexts`
    /// are those of the plain fields, in order, or none of them are there: then
    /// these fields are resolved like the others.
    fn start(
        &mut self,
        lender: Lender<'_>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a>,
        contexts: &'a [Context<'a>],
    ) -> ServerResult<()> {
        let mut contexts = contexts.iter();
        let mut turns = std::mem::take(&mut self.turns);
        self.slots = self.together.row(set.slots());
        for planned in &set.plan.fields {
            let at = self.slots.len();
            let start = self.start_slot(
                lender,
                (&mut turns, cx.waker()),
                set,
                planned,
                &mut contexts,
            )?;
            match start {
                Start::Not => {}
                Start::Came(came) => {
                    let mut cx = std::task::Context::from_waker(turns.waker(at, cx.waker()));
                    self.take_in(at, came, &mut cx, set)?;
                }
                Start::Poll if self.parallel => {
                    let mut cx = std::task::Context::from_waker(turns.waker(at, cx.waker()));
                    self.poll_slot(at, &mut cx, set)?;
                }
                Start::Poll => {}
            }
        }
        self.turns = turns;
        if self.parallel {
            return Ok(());
        }
        self.poll_in_order(cx, set)
    }

    /// Makes the slot of a field, if it is to have one, and calls its resolver.
    // This is apart for the reason that `Set::write_or_start` is.
    #[inline]
    fn start_slot(
        &mut self,
        lender: Lender<'_>,
        (turns, waker): (&mut Turns, &std::task::Waker),
        set: &Set<'a>,
        planned: &'a PlannedField,
        contexts: &mut std::slice::Iter<'a, Context<'a>>,
    ) -> ServerResult<Start<'a>> {
        let slot = match planned.source {
            Source::Typename => return Ok(Start::Not),
            Source::Now(_) if !set.apart(planned) => return Ok(Start::Not),
            Source::Nested(slot) if !set.apart(planned) => {
                if set.plan.nested_waits.load(Ordering::Relaxed) {
                    let slot = self.held_slot(set, planned, slot);
                    self.slots.push(slot);
                    return Ok(Start::Poll);
                }
                self.held += 1;
                Slot::Held
            }
            Source::Quick(slot) if !set.apart(planned) => {
                let ctx = set.context(planned);
                let out = beside(&mut self.beside, set.plan, set.scope.spent());
                let from = out.mark();
                write_quick(&set.object, planned, slot, &set.scope, &ctx, out)
                    .map_err(|err| *err)?;
                if set.plan.is_checked {
                    set.scope.check(out).map_err(|err| *err)?;
                }
                Slot::Beside(from, out.mark())
            }
            _ => {
                self.unresolved += 1;
                match set.resolver(planned, contexts) {
                    Resolver::Plain(object, slot, plain) if self.parallel => {
                        let waker = turns.waker(self.slots.len(), waker);
                        let mut cx = std::task::Context::from_waker(waker);
                        let together = Some((&mut self.together, lender));
                        match call_plain(object, slot, plain, &mut cx, together)? {
                            Err(future) => Slot::Open(Resolver::Called(future, plain), Turn::Later),
                            Ok(came) => {
                                let at = self.slots.len();
                                self.slots.push(Slot::Written);
                                let next = match &came {
                                    Came::Returned(result, _) => {
                                        self.write_next(at, result, set)?
                                    }
                                    Came::Value(_) => Next::Not,
                                };
                                match next {
                                    Next::Plain => std::mem::forget(came),
                                    Next::Kept => {}
                                    Next::Not => return Ok(Start::Came(came)),
                                }
                                return Ok(Start::Not);
                            }
                        }
                    }
                    resolver => {
                        self.slots.push(Slot::Open(resolver, Turn::First));
                        return Ok(Start::Poll);
                    }
                }
            }
        };
        self.slots.push(slot);
        Ok(Start::Not)
    }

    fn start_held(&mut self, set: &Set<'a>) {
        let mut at = 0;
        for planned in &set.plan.fields {
            if !Self::has_slot(set, planned) {
                continue;
            }
            if let (Source::Nested(slot), Slot::Held) = (planned.source, &self.slots[at]) {
                self.held -= 1;
                self.slots[at] = self.held_slot(set, planned, slot);
            }
            at += 1;
        }
    }

    /// Writes a field the object holds beside the text, or starts its resolver
    /// if it has to wait.
    fn held_slot(&mut self, set: &Set<'a>, planned: &'a PlannedField, slot: u16) -> Slot<'a> {
        let out = beside(&mut self.beside, set.plan, set.scope.spent());
        let from = out.mark();
        if set.write_held(planned, slot, out) {
            Slot::Beside(from, out.mark())
        } else {
            out.rollback(from);
            self.unresolved += 1;
            Slot::Open(Resolver::Whole(set.resolve(planned)), Turn::First)
        }
    }

    /// Writes the rest of the object once the values of its slots are there.
    fn write_rest(&mut self, cx: &std::task::Context<'_>, set: &Set<'a>) -> ServerResult<()> {
        let plan = set.plan;
        let mut out = self
            .out
            .take()
            .unwrap_or_else(|| text_of(plan, set.scope.spent()));
        while let Some(planned) = plan.fields.get(self.written) {
            if plan.is_checked {
                set.scope.check(&mut out).map_err(|err| *err)?;
            }
            begin_field(planned, &mut out);
            let mark = out.mark();
            if self.write_field(set, planned, &mut out) == Some(true) {
                continue;
            }
            out.rollback(mark);
            if matches!(planned.source, Source::Nested(_)) {
                plan.nested_waits.store(true, Ordering::Relaxed);
            }
            let resolver = Resolver::Whole(set.resolve(planned));
            self.start_late(cx, set, resolver, &mut out)?;
            self.next += usize::from(Self::has_slot(set, planned));
            self.written += 1;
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
            Source::Now(_) => set.apart(planned),
            _ => true,
        }
    }
}

/// What is left to do for a field after its slot was made.
enum Start<'a> {
    Not,
    /// Its resolver was called and gave this.
    Came(Came<'a>),
    /// Its resolver is to be polled.
    Poll,
}

/// An object and the fields that are asked of it.
struct Set<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    object: ObjectRef<'a>,
    scope: WriteScope<'a>,
    plan: &'a Plan,
    way: Way<'a>,
    /// Whether fields go through their resolvers although the object holds them: all
    /// of them, or those that extensions are told of.
    each: bool,
    /// Whether it is all of them.
    every: bool,
    /// How many fields the request counts as waiting, see [`Self::count_waiting`]. It is
    /// here as there is room next to these.
    waiting: AtomicU32,
}

impl Drop for Set<'_> {
    #[inline]
    fn drop(&mut self) {
        self.scope.spent().remove_others(*self.waiting.get_mut());
    }
}

impl<'a> Set<'a> {
    /// Counts the fields that wait until the object is done, but for one: the item of a
    /// list that the object is counts for that.
    #[inline]
    fn count_waiting(&self, fields: usize) {
        // Only the task of the object is here.
        let counted = self.waiting.load(Ordering::Relaxed);
        if fields > counted as usize + 1 {
            let counted = self.scope.spent().add_others(counted, fields);
            self.waiting.store(counted, Ordering::Relaxed);
        }
    }

    fn context(&self, planned: &'a PlannedField) -> Context<'a> {
        self.scope.context(self.ctx.path_node.as_ref(), planned)
    }

    /// Whether the field goes through its resolver although the object holds it.
    #[inline(always)]
    fn apart(&self, planned: &PlannedField) -> bool {
        self.each && (self.every || is_told(&self.scope, &self.plan.type_name, planned))
    }

    /// How many slots there may be.
    fn slots(&self) -> usize {
        if self.each {
            self.plan.fields.len()
        } else {
            self.plan.slots
        }
    }

    /// The resolver of a field that has one. `contexts` are those of the plain
    /// fields, in order. When there are none, these are resolved like others.
    // As with `write_leaf`, a call for each field takes longer than this does.
    #[inline(always)]
    fn resolver(
        &self,
        planned: &'a PlannedField,
        contexts: &mut std::slice::Iter<'a, Context<'a>>,
    ) -> Resolver<'a> {
        if let Source::Call(slot) | Source::Ready(slot) = planned.source
            && planned.is_plain()
            && let Some(ctx) = contexts.next()
            && let Some(ObjectRef::Dyn(part)) = part_of(self.object, planned)
        {
            let nullable = planned.nullable;
            return Resolver::Plain(part, slot, Plain { ctx, nullable });
        }
        Resolver::Whole(self.resolve(planned))
    }

    /// Writes a field, or its key and gives what resolves it.
    // Not always inlined: without optimizations its caller would have a large frame then,
    // for all that is in a field.
    #[inline]
    fn write_or_start(
        &self,
        planned: &'a PlannedField,
        contexts: &mut std::slice::Iter<'a, Context<'a>>,
        out: &mut JsonWriter,
    ) -> ServerResult<Option<Resolver<'a>>> {
        let scope = &self.scope;
        begin_field(planned, out);
        match planned.source {
            Source::Typename => {
                out.string(&self.plan.type_name);
                Ok(None)
            }
            Source::Now(slot) | Source::Nested(slot) => {
                let mark = out.mark();
                if write_held(&self.object, planned, slot, scope, out) {
                    return Ok(None);
                }
                out.rollback(mark);
                if planned.settled() == Some(true)
                    && let Some(at) = &self.ctx.path_node
                {
                    write_nested(&self.object, planned, slot, scope, at, out)
                        .map_err(|err| *err)?;
                    return Ok(None);
                }
                Ok(Some(Resolver::Whole(self.resolve(planned))))
            }
            Source::Quick(slot) => {
                let ctx = scope.context(self.ctx.path_node.as_ref(), planned);
                write_quick(&self.object, planned, slot, scope, &ctx, out).map_err(|err| *err)?;
                Ok(None)
            }
            _ => Ok(Some(self.resolver(planned, contexts))),
        }
    }

    /// The future that does all there is to do for a field.
    fn resolve(&self, planned: &'a PlannedField) -> FieldFuture<'a> {
        resolve_field(self.object, planned, self.way, self.context(planned))
    }

    fn write_held(&self, planned: &PlannedField, slot: u16, out: &mut JsonWriter) -> bool {
        write_held(&self.object, planned, slot, &self.scope, out)
    }

    /// Writes the fields that the object holds up to the next one with a slot. `None`
    /// if there is none, or if one of them has to wait.
    #[inline]
    fn next_with_slot(
        &self,
        written: &mut usize,
        out: &mut JsonWriter,
    ) -> Option<&'a PlannedField> {
        loop {
            let planned = self.plan.fields.get(*written)?;
            if Fields::has_slot(self, planned) {
                return Some(planned);
            }
            let mark = out.mark();
            begin_field(planned, out);
            if let Source::Typename = planned.source {
                out.string(&self.plan.type_name);
            } else if !self.write_held_field(planned, out) {
                out.rollback(mark);
                return None;
            }
            *written += 1;
        }
    }

    /// The same for a field that may be none of these.
    fn write_held_field(&self, planned: &PlannedField, out: &mut JsonWriter) -> bool {
        match planned.source {
            Source::Now(slot) | Source::Nested(slot) => self.write_held(planned, slot, out),
            _ => false,
        }
    }
}

/// Writes a field that the object holds, unless something in it has to wait.
#[inline(always)]
pub(super) fn write_held(
    object: &ObjectRef<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    let inner;
    let part = if planned.parts.is_empty() {
        object
    } else {
        inner = part_of(*object, planned);
        match &inner {
            Some(part) => part,
            None => return false,
        }
    };
    write_now(part.held(slot), scope, &planned.field, out)
}

/// Calls the resolver of a [`Source::Quick`] field, and writes what it returns.
/// An error comes with its path. It is reported here if the field may be `null`.
#[inline(always)]
pub(super) fn write_quick(
    object: &ObjectRef<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    // Neither this nor something to wait for happens to the objects the macros make.
    let inner;
    let part = if planned.parts.is_empty() {
        object
    } else {
        inner = part_of(*object, planned);
        match &inner {
            Some(part) => part,
            None => return finish_quick(None, planned, scope, ctx, out),
        }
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
            Ok(ctx.add_error_for_null(*err)?)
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

/// What a response has around the text of a root, which is written into the same
/// memory: `{"data":` and `}`.
const AROUND: usize = 9;

/// The text of an object, with room for about what the last one took.
fn text_of(plan: &Plan, spent: &Spent) -> JsonWriter {
    // A key asks for more room than it takes.
    writer(take_room(&plan.size, spent))
}

fn writer(room: Ahead) -> JsonWriter {
    JsonWriter::with_capacity(room.size() + Key::ROOM)
}

/// The text beside that of an object.
fn beside<'t>(text: &'t mut Option<JsonWriter>, plan: &Plan, spent: &Spent) -> &'t mut JsonWriter {
    text.get_or_insert_with(|| writer(take_room(&plan.beside, spent)))
}

/// The most room for a text of which nothing is written yet. One that gets longer than
/// this grows with few copies.
const MOST_ROOM: usize = 16 * 1024;

/// So much room is there for every text, if the last ones took as much.
const LEAST_ROOM: usize = 512;

/// How long the last texts were is a hint for the next one, and no more than that: they
/// may be of another request with other data. An object may hold its text for as long as
/// it waits, with thousands of others. So each that is begun leaves the next one half of
/// the room, until one is done and says how long it was. However many wait, all of them
/// together have no more than twice [`MOST_ROOM`] beyond [`LEAST_ROOM`] for each. A
/// request with thousands of plans has [`Spent::take_ahead`] for all of them.
#[inline]
fn take_room(size: &AtomicUsize, spent: &Spent) -> Ahead {
    let room = room_of(size, spent);
    if room.size() > LEAST_ROOM {
        size.store((room.size() / 2).max(LEAST_ROOM), Ordering::Relaxed);
    }
    room
}

/// As much as the last ones took, or [`LEAST_ROOM`] for a request that took too much for
/// this reason already.
#[inline]
fn room_of(size: &AtomicUsize, spent: &Spent) -> Ahead {
    spent.take_ahead(size.load(Ordering::Relaxed), LEAST_ROOM)
}

/// Notes how long the text of an object is, for the room the next one gets.
pub(super) fn note_size(plan: &Plan, len: usize) {
    note_text(&plan.size, len);
}

/// The next one gets as much again, unless this one was much longer than those before:
/// a few large ones in a row reach their size soon enough.
fn note_text(size: &AtomicUsize, len: usize) {
    // Taking the room has halved it.
    note(size, len.min(MOST_ROOM), 4);
}

/// The same for the futures of an object. They are all there once it is begun, so the
/// next one that begins has this already.
fn note_futures(size: &AtomicUsize, bytes: usize) {
    note(size, bytes.min(TOGETHER_ALL), 2);
}

/// It goes up to `times` as much at once, and halfway down.
fn note(size: &AtomicUsize, len: usize, times: usize) {
    let before = size.load(Ordering::Relaxed);
    let next = if len < before {
        before - (before - len) / 2
    } else {
        len.min((before * times).max(LEAST_ROOM))
    };
    size.store(next, Ordering::Relaxed);
}

/// Writes the key of a field, and what is before it: a comma, or the brace that
/// opens the object.
#[inline]
pub(super) fn begin_field(planned: &PlannedField, out: &mut JsonWriter) {
    out.key(&planned.key);
}

/// Closes the object once its fields are there.
#[inline]
pub(super) fn end_object(plan: &Plan, out: &mut JsonWriter) {
    out.raw(if plan.fields.is_empty() { "{}" } else { "}" });
}

/// Writes a whole object if none of its fields has to wait. `at` is its path,
/// see [`write_view`].
pub(super) fn write_object_now(
    object: &ObjectRef<'_>,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    // An error is reported by the resolver that then runs instead.
    let Ok(plan) = scope.plan(&field.node.selection_set.node, *object) else {
        return Wrote::Waits;
    };
    let immediate = plan.immediate.load(Ordering::Relaxed);
    if immediate == IMMEDIATE {
        return write_all_held::<false>(object, plan, scope, out);
    }
    if immediate == IMMEDIATE_CHECKED {
        return write_all_held::<true>(object, plan, scope, out);
    }
    if immediate == IMMEDIATE_NUMBERS || immediate == IMMEDIATE_MIXED {
        return match object {
            ObjectRef::Plain(object) if immediate == IMMEDIATE_NUMBERS => {
                write_rows::<false>(*object, plan, scope, out)
            }
            ObjectRef::Plain(object) => write_rows::<true>(*object, plan, scope, out),
            // A plan is for objects with one table, and only these have it.
            ObjectRef::Dyn(_) => write_all_held::<true>(object, plan, scope, out),
        };
    }
    let written = match at {
        // Once a resolver was called there is no way back, so this is only
        // for objects in which nothing has to wait.
        Some(at) if plan.settled() == Some(true) => {
            if plan.is_checked {
                write_calls::<true>(object, plan, scope, at, out)
            } else {
                write_calls::<false>(object, plan, scope, at, out)
            }
        }
        _ => return Wrote::Waits,
    };
    match written {
        Ok(()) => Wrote::Done,
        Err(err) => Wrote::Failed(err),
    }
}

/// Writes an object that holds all of its fields. `CHECK` is
/// [`Plan::is_checked`].
fn write_all_held<const CHECK: bool>(
    object: &ObjectRef<'_>,
    plan: &Plan,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    for planned in &plan.fields {
        if CHECK && let Err(err) = scope.check(out) {
            return Wrote::Failed(err);
        }
        begin_field(planned, out);
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) | Source::Nested(slot)
                if write_held(object, planned, slot, scope, out) => {}
            _ => {
                plan.immediate.store(NOT_IMMEDIATE, Ordering::Relaxed);
                return Wrote::Waits;
            }
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// Fields of an object that holds them, as long as they are numbers and the like.
struct NumberFields<'s, 'a> {
    reader: Reader<'a>,
    fields: &'s [PlannedField],
}

impl NarrowRow<{ Key::ROOM }> for NumberFields<'_, '_> {
    #[inline(always)]
    fn at(&mut self, index: usize) -> Option<(&[u8; Key::ROOM], usize, Narrow)> {
        let planned = self.fields.get(index)?;
        let Source::Now(slot) = planned.source else {
            return None;
        };
        let (key, len) = planned.key.block()?;
        Some((key, len, self.reader.number(slot)?))
    }
}

/// The same for fields that may be texts too, or anything else.
struct MixedFields<'s, 'a> {
    object: HeldObject<'a>,
    reader: Reader<'a>,
    fields: &'s [PlannedField],
    scope: &'s WriteScope<'s>,
    /// The value that ended the row, as it is not asked for a second time.
    other: Option<View<'a>>,
}

impl MixedRow<{ Key::ROOM }> for MixedFields<'_, '_> {
    #[inline(always)]
    fn at(&mut self, index: usize) -> Option<(&[u8; Key::ROOM], usize, Mixed<'_>)> {
        let planned = self.fields.get(index)?;
        let Source::Now(slot) = planned.source else {
            return None;
        };
        let (key, len) = planned.key.block()?;
        if let Some(value) = self.reader.value(slot) {
            return Some((key, len, value));
        }
        let view = self.object.held(slot);
        let Some(value) = short(&view, self.scope) else {
            self.other = Some(view);
            return None;
        };
        // There is nothing in it to drop, see `write_now`.
        std::mem::forget(view);
        Some((key, len, value))
    }
}

/// Writes an object that holds all of its fields, as many at a time as there can be.
/// `MIXED` is whether some may be no numbers.
///
/// The length of the response is looked at before each of these rows, if it is at all.
#[inline(never)]
fn write_rows<const MIXED: bool>(
    object: HeldObject<'_>,
    plan: &Plan,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let reader = object.reader(scope.has_long_ints());
    let mut fields = plan.fields.as_slice();
    while !fields.is_empty() {
        if plan.is_checked
            && let Err(err) = scope.check(out)
        {
            return Wrote::Failed(err);
        }
        let (wrote, other) = if MIXED {
            let mut row = MixedFields {
                object,
                reader,
                fields,
                scope,
                other: None,
            };
            (out.mixed(fields.len(), &mut row), row.other)
        } else {
            let mut row = NumberFields { reader, fields };
            (out.narrow(fields.len(), &mut row), None)
        };
        fields = fields.get(wrote..).unwrap_or_default();
        if wrote == JsonWriter::ROW {
            continue;
        }
        // There was no room, or this one is none of these.
        let Some((planned, rest)) = fields.split_first() else {
            break;
        };
        fields = rest;
        begin_field(planned, out);
        let view = match (other, &planned.source) {
            (Some(view), _) => Some(view),
            (None, Source::Now(slot)) => Some(object.held(*slot)),
            (None, _) => None,
        };
        if !view.is_some_and(|view| write_now(view, scope, &planned.field, out)) {
            plan.immediate.store(NOT_IMMEDIATE, Ordering::Relaxed);
            return Wrote::Waits;
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// The same for an object with resolvers to call, in it or in an object that it
/// has. From here on nothing is resolved a second time: what fails is an error.
fn write_calls<const CHECK: bool>(
    object: &ObjectRef<'_>,
    plan: &Plan,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let Some(first) = plan.fields.first() else {
        end_object(plan, out);
        return Ok(());
    };
    // One for all of the fields without selections. Only the field is another
    // one each time.
    let mut ctx = scope.context(Some(at), first);
    for planned in &plan.fields {
        if CHECK {
            scope.check(out)?;
        }
        begin_field(planned, out);
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) | Source::Nested(slot) => {
                let mark = out.mark();
                if write_held(object, planned, slot, scope, out) {
                    continue;
                }
                out.rollback(mark);
                write_nested(object, planned, slot, scope, at, out)?;
            }
            Source::Quick(slot) => {
                ctx.item = &planned.field;
                ctx.path_node = Some(field_path(Some(at), planned));
                write_quick(object, planned, slot, scope, &ctx, out)?;
            }
            Source::Ready(slot) => write_ready(object, planned, slot, scope, at, out)?,
            // A plan with one of the others is not settled.
            _ => {
                let ctx = scope.context(Some(at), planned);
                write_error(no_value(&ctx), planned, &ctx, out)?;
            }
        }
    }
    end_object(plan, out);
    Ok(())
}

/// Writes a field that the object holds, with objects in it that have resolvers.
fn write_nested(
    object: &ObjectRef<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let ctx = scope.context(Some(at), planned);
    match part_of(*object, planned) {
        Some(part) => write_settled(Returned::view(part.held(slot)), planned, scope, &ctx, out),
        None => write_error(no_value(&ctx), planned, &ctx, out),
    }
}

/// Calls the resolver of a [`Source::Ready`] field, and writes what it returns.
fn write_ready(
    object: &ObjectRef<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let ctx = scope.context(Some(at), planned);
    let started = part_of(*object, planned).map(|part| part.call(slot, &ctx).start(&ctx));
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
) -> Result<(), Box<ServerError>> {
    let mark = out.mark();
    match write_returned(&returned, scope, ctx, out) {
        Ok(None) => Ok(()),
        Ok(Some(rest)) => write_rest(returned, rest, mark, planned, ctx, out),
        Err(err) => {
            out.rollback(mark);
            write_error(*err, planned, ctx, out)
        }
    }
}

/// Resolves the rest of such a value, when there is an error in it that has to
/// be reported.
///
/// Nothing in it waits: that is what the types told when the plan was settled.
/// Were something to wait all the same, that is an error, as resolvers were
/// called already and none may be called twice.
#[cold]
#[inline(never)]
fn write_rest(
    returned: Returned<'_>,
    rest: Rest,
    mark: Mark,
    planned: &PlannedField,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let mut future = match rest {
        Rest::Whole => {
            out.rollback(mark);
            finish_field(returned, ctx, planned.nullable)
        }
        Rest::Items(items) => {
            let begun = Begun {
                out: out.split_off(mark),
                items,
            };
            finish_list(returned, begun, ctx, planned.nullable)
        }
    };
    let mut cx = std::task::Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(Ok(value)) => {
            out.put(value.unwrap_or_default());
            Ok(())
        }
        Poll::Ready(Err(err)) => Err(Box::new(err)),
        Poll::Pending => write_error(no_value(ctx), planned, ctx, out),
    }
}

#[cold]
#[inline(never)]
fn write_error(
    err: ServerError,
    planned: &PlannedField,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    match failed(ctx, planned.nullable, err) {
        Ok(value) => {
            out.put(value);
            Ok(())
        }
        Err(err) => Err(Box::new(err)),
    }
}
