// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::{Future, poll_fn},
    ops::Range,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Poll, Waker, ready},
};

#[cfg(feature = "dynamic-schema")]
use futures_util::future::Either;
use graphql_turbo_value::__private::{Key, Mark, Spot, TextRow};

use crate::parser::__private::plan::{
    IMMEDIATE, IMMEDIATE_MIXED, IMMEDIATE_NUMBERS, NOT_IMMEDIATE, Plan, PlannedField, Source,
};
#[cfg(feature = "dynamic-schema")]
use crate::resolver_utils::container::OfNames;
use crate::{
    Context, ContextSelectionSet, Error, ErrorCode, JsonWriter, Positioned, QueryPathNode,
    ServerError, ServerResult, Value,
    budget::{
        Ahead, CHARGED_ALONE, Held, Kept,
        side_by_side::{Begun, Children, Next, Order, Siblings, SideBySide, Turn},
    },
    context::QueryEnv,
    parser::{types::Field, with_stack},
    resolver_utils::{
        WriteScope,
        container::{
            FieldFuture, Form, Holds, ObjectRef, OfHeld, OfRust, Way, failed, finish, finish_field,
            finish_list, part_of, resolve_field,
        },
        layout::{HeldObject, Reader},
        list::{FirstItems, begin_items},
        output::{Call, Kind, Returned, Started, View, Waiting, resolver_error},
        pinned::{Lender, Row, TOGETHER_ALL, Together},
        plan::field_path,
        rows::may_batch,
        stage::{Rests, Staged, Stays, ToPoll, Waited},
        value::{Wrote, write_leaf, write_now, write_view},
    },
    types::introspection_only,
};
#[cfg(feature = "incremental-delivery")]
use crate::{
    budget::Reserved,
    resolver_utils::{
        later::stay_object,
        outbox::note_told,
        stage::{leave, may_have_text},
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
/// Resolvers run first, and there is no text before one of their values is there.
/// Until then an object that waits is no more than their futures. What they give
/// goes straight into the text if that is as far, which it mostly is.
// One future for the forms, so that who awaits it has room for one.
#[inline]
pub(crate) fn resolve_object<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    object: ObjectRef<'a>,
    root: Option<Root>,
) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
    #[cfg(feature = "dynamic-schema")]
    return match object {
        ObjectRef::Rust(object) => {
            Either::Left(resolve_form::<OfRust, _>(ctx, object, root).inside())
        }
        ObjectRef::Named(object) => {
            Either::Right(resolve_form::<OfNames, _>(ctx, object, root).inside())
        }
    };
    #[cfg(not(feature = "dynamic-schema"))]
    {
        let ObjectRef::Rust(object) = object;
        resolve_form::<OfRust, _>(ctx, object, root).inside()
    }
}

/// Who asks for an object: what has the context of it, and what becomes of its text.
pub(super) trait Owner: Send + Sync {
    fn ctx(&self) -> &ContextSelectionSet<'_>;

    fn end(&self, result: ServerResult<Value>) -> ServerResult<Value>;

    /// The plan, if it is not the one of the selection set.
    #[cfg(feature = "incremental-delivery")]
    fn plan(&self) -> Option<&Plan> {
        None
    }
}

impl Owner for &ContextSelectionSet<'_> {
    #[inline]
    fn ctx(&self) -> &ContextSelectionSet<'_> {
        self
    }

    #[inline]
    fn end(&self, result: ServerResult<Value>) -> ServerResult<Value> {
        result
    }
}

/// How the fields of an object are resolved, for its [`Set`].
#[derive(Clone, Copy)]
struct Asked<'a> {
    plan: &'a Plan,
    order: Order,
    hooks: bool,
    closed: bool,
}

impl<'a> Asked<'a> {
    // For each object, and only in two places. With less it depends on what else is compiled
    // whether it is a part of them.
    #[inline(always)]
    fn of<F: Form>(
        ctx: &'a ContextSelectionSet<'a>,
        object: F::Object<'a>,
        root: Option<Root>,
        #[cfg(feature = "incremental-delivery")] own: Option<&'a Plan>,
    ) -> ServerResult<Self> {
        let order = if root == Some(Root::Mutation) || F::any(object).is_serial() {
            Order::InTurn
        } else {
            Order::Together
        };
        #[cfg(not(feature = "incremental-delivery"))]
        let plan = WriteScope::new(ctx).plan::<F>(&ctx.item.node, object)?;
        #[cfg(feature = "incremental-delivery")]
        let plan = match own {
            Some(plan) => plan,
            None => {
                let scope = WriteScope::new(ctx);
                let plan = scope.plan::<F>(&ctx.item.node, object)?;
                match plan.later {
                    None => plan,
                    Some(_) => scope.plan_with_room(plan, &ctx.item.node, (F::any(object), 1))?,
                }
            }
        };
        Ok(Self {
            plan,
            order,
            hooks: ctx.query_env.extensions.has_resolve_hooks() && has_told(ctx, plan),
            closed: root.is_some() && introspection_only(ctx.schema_env, ctx.query_env),
        })
    }

    /// See [`Set::every`].
    #[inline]
    fn every(&self) -> bool {
        self.order == Order::InTurn || self.closed
    }

    /// See [`Set::each`].
    #[inline]
    fn each(&self) -> bool {
        self.every() || self.hooks
    }

    #[inline]
    fn set<F: Form>(self, ctx: &'a ContextSelectionSet<'a>, object: F::Object<'a>) -> Set<'a, F> {
        Set {
            way: Way {
                type_name: &self.plan.type_name,
                hooks: self.hooks,
                closed: self.closed,
            },
            each: self.each(),
            every: self.every(),
            scope: WriteScope::new(ctx),
            plan: self.plan,
            ctx,
            object,
        }
    }
}

/// How many slots an object may have. For `each`, see [`Set::each`].
#[inline]
fn slots_of(plan: &Plan, each: bool) -> usize {
    if each { plan.fields.len() } else { plan.slots }
}

/// The contexts of the plain fields of an object, whose resolvers borrow them. An object
/// has one most often.
enum Contexts<'a> {
    None,
    One(Context<'a>),
    Many(Row<Context<'a>>),
}

impl<'a> Contexts<'a> {
    /// One for each of the plain fields.
    #[inline]
    fn each(ctx: &'a ContextSelectionSet<'a>, plan: &'a Plan) -> impl Iterator<Item = Context<'a>> {
        let scope = WriteScope::new(ctx);
        let parent = ctx.path_node.as_ref();
        let plain = plan.fields.iter().filter(|planned| planned.is_plain());
        plain.map(move |planned| scope.context(parent, planned))
    }

    /// For more than one of them: in the memory of the object, or in some of their own if
    /// it has none.
    #[inline(never)]
    fn many(
        ctx: &'a ContextSelectionSet<'a>,
        plan: &'a Plan,
        plain: usize,
        open: Option<&mut Open<'_>>,
    ) -> Self {
        let mut many = match open {
            Some(open) => open.fields.together.row(plain),
            None => Together::beside(Row::<Context<'a>>::bytes(plain), Ahead::NONE).row(plain),
        };
        Self::each(ctx, plan).for_each(|ctx| many.push(ctx));
        Self::Many(many)
    }

    #[inline]
    fn all(&self) -> &[Context<'a>] {
        match self {
            Self::None => &[],
            Self::One(one) => std::slice::from_ref(one),
            Self::Many(many) => many,
        }
    }
}

/// [`resolve_object`] for one of the forms.
///
/// There is one of these for each row that waits, so it keeps nothing that can be had
/// from the rest of it. An `async fn` would have room twice for all that it is given.
#[allow(clippy::manual_async_fn)] // See above.
pub(super) fn resolve_form<'a, F: Form, O: Owner + 'a>(
    owner: O,
    object: F::Object<'a>,
    root: Option<Root>,
) -> Staged<impl Future<Output = ServerResult<Value>> + Send + 'a> {
    Staged::new(async move {
        let ctx = owner.ctx();
        let result = match Asked::of::<F>(
            ctx,
            F::near(object),
            root,
            #[cfg(feature = "incremental-delivery")]
            owner.plan(),
        ) {
            // What is made here is borrowed by the future below and not moved into it: to move
            // it takes longer than to make it.
            Ok(ref asked) => {
                let object = &object;
                let contexts;
                let mut open = None;
                contexts = begin(ctx, asked, &mut open);
                let contexts = contexts.all();
                let open = &mut open;
                poll_fn(move |cx| {
                    with_stack!(asked.plan.nests(), {
                        let set = asked.set::<F>(ctx, F::near(*object));
                        match open {
                            None => write_at_once(cx, &set, asked.order, contexts, open),
                            Some(open) => open.poll(cx, &set, contexts),
                        }
                    })
                })
                .await
            }
            Err(err) => Err(err),
        };
        owner.end(result)
    })
}

/// Whether an object of which so many fields had to wait is begun without slots, like one
/// of which none had to: its fields are written once, and those that have to wait get a
/// place in the text. That is so for an object with a lot of fields if few are expected
/// to. A slot takes more memory than most values.
const fn goes_straight(plan: &Plan, waits: usize) -> bool {
    const MANY: usize = 32;
    plan.slots >= MANY && waits.saturating_mul(4) <= plan.slots
}

/// The contexts of an object. It is made [`Open`] if some of its fields are expected to
/// wait.
// Always inlined: the one context that most objects have is made from what is in registers.
#[inline(always)]
fn begin<'a: 'o, 'o>(
    ctx: &'a ContextSelectionSet<'a>,
    asked: &Asked<'a>,
    open: &mut Option<Open<'o>>,
) -> Contexts<'a> {
    let plan = asked.plan;
    let waits = plan.waits.load(Ordering::Relaxed) as usize;
    let plain = if waits != 0 || asked.each() {
        open_first(ctx, asked, waits, open)
    } else {
        plan.plain
    };
    match plain {
        0 => Contexts::None,
        1 => {
            let first = Contexts::each(ctx, plan).next();
            first.map_or(Contexts::None, Contexts::One)
        }
        _ => Contexts::many(ctx, plan, plain, open.as_mut()),
    }
}

/// Makes an object [`Open`] before its fields are begun, unless it goes straight all the
/// same. Gives how many contexts it is to have.
#[inline(never)]
fn open_first<'a: 'o, 'o>(
    ctx: &'a ContextSelectionSet<'a>,
    asked: &Asked<'a>,
    waits: usize,
    open: &mut Option<Open<'o>>,
) -> usize {
    let plan = asked.plan;
    let scope = &WriteScope::new(ctx);
    // Once the others have as much memory as they may, it has no more than its text and
    // what waits.
    if scope.requested().holds_enough(scope.limits()) {
        return 0;
    }
    let each = asked.each();
    let plain = if each { 0 } else { plan.plain };
    if each || !goes_straight(plan, waits) {
        let rows = Row::<Context<'a>>::bytes(if plain == 1 { 0 } else { plain });
        let bytes = rows + Row::<Slot<'o>>::bytes(slots_of(plan, each));
        let open = open.insert(Open::new(scope, asked.order, bytes));
        open.fields.together = Together::beside(bytes, room_of(&plan.futures, scope));
    }
    plain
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

/// The fields of an object that do not go into its text in their turn. Most objects have
/// none, so there is nothing of this before the first one, and nothing to drop then.
#[derive(Default)]
struct LateFields<'a> {
    /// Those with a place in the text. `None` for one that is there now.
    waits: Vec<Option<LateField<'a>>>,
    /// What is left of fields whose text is there, and then of the object.
    kept: Rests<'a>,
}

impl<'a> LateFields<'a> {
    /// How many fields have a place in the text, or had one.
    #[inline]
    fn places(late: Option<&Self>) -> usize {
        late.map_or(0, |late| late.waits.len())
    }

    /// Leaves a place for what is left of a field. `false` if there is nothing.
    #[inline]
    fn wait(&mut self, left: Option<Resolver<'a>>, out: &mut JsonWriter) -> bool {
        let Some(resolver) = left else {
            return false;
        };
        let hole = out.hole();
        self.waits.push(Some(LateField { hole, resolver }));
        true
    }
}

/// A field that has nothing but a resolver.
#[derive(Clone, Copy)]
struct Plain<'a> {
    ctx: &'a Context<'a>,
    /// Few need it, so it is only looked at then.
    planned: &'a PlannedField,
}

impl<'a> Plain<'a> {
    /// Its resolver was just called and has to wait. From here on it holds its arguments.
    #[inline]
    fn waits(self, future: Waiting<'a>) -> Waiting<'a> {
        if self.planned.takes {
            return future.holds(self.ctx);
        }
        future
    }
}

/// What there is to do for a field with a resolver that nothing was done for yet.
enum Begin<'a, F: Form> {
    /// To call it. There is no guard, and nothing else that comes before it.
    Plain(F::Object<'a>, u16, Plain<'a>),
    /// To poll this.
    Whole(FieldFuture<'a>),
}

/// How far the resolver of a field is.
enum Resolver<'a> {
    /// It was called, and has not returned.
    Called(Waiting<'a>, Plain<'a>),
    /// All there is to do for the field.
    Whole(FieldFuture<'a>),
}

impl<'a> Resolver<'a> {
    #[inline(never)]
    fn poll_called(
        &mut self,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'a>,
        kept: &mut Rests<'a>,
    ) -> Poll<ServerResult<Value>> {
        let Self::Called(future, plain) = self else {
            return Poll::Pending;
        };
        let plain = *plain;
        let result = ready!(Pin::new(future).poll(cx));
        match Came::Returned(result, plain).keep(cx, scope, kept)? {
            Ok(value) => Poll::Ready(Ok(value)),
            Err(left) => {
                *self = left;
                Poll::Pending
            }
        }
    }

    /// Keeps what is left once its text was taken.
    fn keep(self, env: &'a QueryEnv, stays: Stays, kept: &mut Rests<'a>) {
        // Nothing else has a text.
        if let Self::Whole(future) = self {
            kept.push(env, (), future.rest(stays));
        }
    }
}

/// What a field ends with. Without a value it is `null`.
type FieldValue = ServerResult<Option<Value>>;

/// Calls the resolver of a plain field, and polls it once. Gives its future if it
/// has to wait.
#[inline(always)]
fn call_plain<'a, F: Form>(
    object: F::Object<'a>,
    slot: u16,
    plain: Plain<'a>,
    cx: &mut std::task::Context<'_>,
    (together, lender): (&mut Together, Lender<'_>),
) -> ServerResult<Result<Came<'a>, Waiting<'a>>> {
    let mut call = together.lend(lender, || F::call(object, slot, plain.ctx));
    // It is polled where it is, and only moved if it has to wait.
    if let Some(future) = call.waiting() {
        return Ok(match Pin::new(future).poll(cx) {
            Poll::Ready(result) => Ok(Came::Returned(result, plain)),
            Poll::Pending => match call.into_waiting() {
                Some(future) => Err(plain.waits(future)),
                None => Ok(Came::Value(Value::Null)),
            },
        });
    }
    Ok(Ok(match call.start(plain.ctx) {
        Ok(Started::Returned(result)) => Came::Returned(result, plain),
        Ok(Started::Waits(future)) => return Ok(Err(plain.waits(future))),
        Err(err) => Came::Value(failed(plain.ctx, plain.planned.nullable, err)?),
    }))
}

/// Polls what is left of a field for the first time, and writes its value if it is
/// there. That is after the functions which made it returned: what is in it may be
/// as deep as the query, and all that called it stays on the stack.
#[inline]
fn poll_left<'a>(
    mut left: Option<Resolver<'a>>,
    cx: &mut std::task::Context<'_>,
    env: &'a QueryEnv,
    out: &mut JsonWriter,
    late: &mut Option<LateFields<'a>>,
) -> ServerResult<Option<Resolver<'a>>> {
    if let Some(Resolver::Whole(future)) = &mut left {
        let (future, waited) = future.to_poll();
        if let Poll::Ready(value) = Pin::new(future).poll(cx) {
            waited.done();
            return write_value(value, out);
        }
        if let Some(waited) = waited.may_have_text(env) {
            return write_early(left, waited, env, out, late);
        }
    }
    Ok(left)
}

/// Writes what is left of a field once that is done: nothing is left then.
#[inline]
fn write_value<'a>(value: FieldValue, out: &mut JsonWriter) -> ServerResult<Option<Resolver<'a>>> {
    out.put(value?.unwrap_or_default());
    Ok(None)
}

/// Writes the text of a field that is not done, if it is there. If not, this gives back
/// what is left of the field.
#[cold]
#[inline(never)]
fn write_early<'a>(
    left: Option<Resolver<'a>>,
    waited: Waited<FieldValue>,
    env: &'a QueryEnv,
    out: &mut JsonWriter,
    late: &mut Option<LateFields<'a>>,
) -> ServerResult<Option<Resolver<'a>>> {
    let Some((text, stays)) = waited.text(env) else {
        return Ok(left);
    };
    out.put(text?.unwrap_or_default());
    if let Some(left) = left {
        left.keep(env, stays, &mut late.get_or_insert_default().kept);
    }
    Ok(None)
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
        scope: &WriteScope<'a>,
        kept: &mut Rests<'a>,
    ) -> ServerResult<Result<Value, Resolver<'a>>> {
        let (result, plain) = match self {
            Self::Returned(result, plain) => (result, plain),
            Self::Value(value) => return Ok(Ok(value)),
        };
        let (ctx, nullable) = (plain.ctx, plain.planned.nullable);
        let returned = match result {
            Ok(returned) => returned,
            Err(err) => return failed(ctx, nullable, resolver_error(ctx, err)).map(Ok),
        };
        let returned = match returned.into_value(scope.limits().response_bytes) {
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
        let (to_poll, waited) = future.to_poll();
        match Pin::new(to_poll).poll(cx) {
            Poll::Ready(value) => {
                waited.done();
                Ok(Ok(value?.unwrap_or_default()))
            }
            Poll::Pending => match waited.may_have_text(scope.query_env) {
                Some(waited) => keep_early(future, waited, scope.query_env, kept),
                None => Ok(Err(Resolver::Whole(future))),
            },
        }
    }
}

/// The text of a field that is not done, if it is there. If not, this is what is left of
/// the field.
#[cold]
#[inline(never)]
fn keep_early<'a>(
    future: FieldFuture<'a>,
    waited: Waited<FieldValue>,
    env: &'a QueryEnv,
    kept: &mut Rests<'a>,
) -> ServerResult<Result<Value, Resolver<'a>>> {
    let Some((text, stays)) = waited.text(env) else {
        return Ok(Err(Resolver::Whole(future)));
    };
    kept.push(env, (), future.rest(stays));
    Ok(Ok(text?.unwrap_or_default()))
}

/// Calls the resolver of a plain field, and writes the value if it is there. Gives what is
/// left if it has to wait. [`poll_left`] is to be called for that.
#[inline]
fn start_plain<'a, F: Form>(
    object: F::Object<'a>,
    slot: u16,
    plain: Plain<'a>,
    cx: &mut std::task::Context<'_>,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> ServerResult<Option<Resolver<'a>>> {
    let mut call = F::call(object, slot, plain.ctx);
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
        Ok(Started::Waits(future)) => Ok(Some(Resolver::Called(plain.waits(future), plain))),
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
                plain.planned.nullable,
            ))))
        }
        Ok(Some(Rest::Items(items))) => {
            let begun = FirstItems {
                out: out.split_off(mark),
                items,
            };
            let future = finish_list(returned, begun, ctx, plain.planned.nullable);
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
    out.put(failed(plain.ctx, plain.planned.nullable, err)?);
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
    Open(Resolver<'a>),
    /// Its value is there.
    Done(Kept),
    /// It is in the text beside, from one place to the other.
    Beside(Mark, Mark),
    /// The object holds it, and it is written with the rest unless something in
    /// it has to wait.
    Held,
    /// It is in the text.
    Written,
}

// An object that waits has one for each field, and one of the other.
const _: () = assert!(size_of::<Slot<'_>>() <= 72);
const _: () = assert!(size_of::<Fields<'_>>() <= 136);

/// What [`Fields::write_next`] did.
enum WroteNext {
    /// It wrote a value that has nothing to drop.
    Plain,
    /// It wrote any other.
    Kept,
    Not,
}

/// How far an object is. It begins no more fields once one of them waits and there is no
/// room for another one, see [`SideBySide`]. Each step goes on where it was then.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Go over the fields once, and write all that is there. None of them is
    /// expected to wait.
    Straight,
    /// Poll the resolvers for the first time.
    Start,
    /// The same for the fields that the object holds, if there is something to wait for.
    StartHeld,
    /// Wait for all of these.
    Wait,
    /// Write the rest of the text.
    Rest,
    /// The text is there but for a few fields.
    WaitLate,
}

/// How far [`Fields::start_some`] got.
enum Progress {
    /// All fields have been started.
    All,
    /// The last one has to wait.
    Waits,
    /// The resolver in this slot is to be polled for the first time.
    Poll(usize),
}

/// How far the fields of an object are.
struct Fields<'a> {
    step: Step,
    /// How many fields the step went over, unless it is [`Step::Rest`].
    begun: u32,
    /// How many contexts these took, or how many slots they have in [`Step::StartHeld`].
    passed: u32,
    slots: Row<Slot<'a>>,
    /// How many slots are `Held`.
    held: u32,
    /// How many fields are in the text.
    written: u32,
    /// How many of these have a slot, which is the number of the next one.
    next: u32,
    /// Whether the text is not to go on before all of the slots have a value: the
    /// next field is one that the object holds, and something in it has to wait.
    stopped: bool,
    /// What the request counts for the object.
    memory: Held,
    /// The text, once there is something in it that had to be resolved.
    out: Option<JsonWriter>,
    /// The fields that were there at once, next to some that have to wait.
    beside: Option<JsonWriter>,
    /// The futures of the slots.
    together: Together,
    late: Option<LateFields<'a>>,
}

impl<'a> Fields<'a> {
    const fn new(memory: Held) -> Self {
        Fields {
            memory,
            step: Step::Start,
            begun: 0,
            passed: 0,
            slots: Row::new(),
            held: 0,
            written: 0,
            next: 0,
            stopped: false,
            out: None,
            late: None,
            beside: None,
            together: Together::beside(0, Ahead::NONE),
        }
    }

    /// Takes the object as far as it gets.
    fn poll<F: Form>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        level: &mut SideBySide<'a>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> Poll<ServerResult<Value>> {
        if matches!(self.step, Step::Start | Step::StartHeld | Step::Wait) {
            ready!(self.poll_slots(cx, level, set, contexts))?;
        }
        let mut places = Places {
            fields: self,
            set,
            contexts,
        };
        let polled = level.poll(cx, set.scope.limits(), &mut places)?;
        self.end_poll(polled, set)
    }

    /// Gives the text if nothing in it waits any more.
    #[inline]
    fn end_poll<F: Form>(
        &mut self,
        polled: Poll<()>,
        set: &Set<'a, F>,
    ) -> Poll<ServerResult<Value>> {
        if polled.is_ready() {
            Poll::Ready(self.finish(set))
        } else {
            self.check_kept(set)?;
            Poll::Pending
        }
    }

    /// Takes the slots as far as they get. The rest of the text is next once all of them
    /// have their values.
    // Not in `poll`, where an object without slots would pay for what this needs.
    #[inline(never)]
    fn poll_slots<F: Form>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        level: &mut SideBySide<'a>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> Poll<ServerResult<()>> {
        let is_start = self.step == Step::Start;
        let mut slots = Slots {
            fields: self,
            set,
            contexts,
        };
        let polled = level.poll(cx, set.scope.limits(), &mut slots)?;
        if is_start {
            // The next object may begin before this one is there.
            note_futures(&set.plan.futures, self.together.wanted());
            if let Some(beside) = &self.beside {
                note_text(&set.plan.beside, beside.len());
            }
        }
        if polled.is_pending() {
            self.check_begun(is_start, set)?;
            return Poll::Pending;
        }
        self.step = Step::Rest;
        level.begin_again();
        Poll::Ready(Ok(()))
    }

    /// The same for an object whose slots have to wait, which may have begun just now.
    #[inline]
    fn check_begun<F: Form>(&mut self, is_start: bool, set: &Set<'a, F>) -> ServerResult<()> {
        if is_start && self.out.is_none() && set.plan.keys >= CHARGED_ALONE {
            self.count_keys(set)?;
        }
        self.check_kept(set)
    }

    /// Notes the keys of an object that has no text yet. Others may begin before it has
    /// some, and none is to if the response is too long with the keys alone.
    #[cold]
    #[inline(never)]
    fn count_keys<F: Form>(&mut self, set: &Set<'a, F>) -> ServerResult<()> {
        let mut out = JsonWriter::default();
        out.add_charged(set.plan.keys);
        self.out = Some(out);
        set.scope.add_bytes(set.plan.keys).map_err(|err| *err)
    }

    /// Notes the text there is so far, as it is kept.
    #[inline]
    fn check_kept<F: Form>(&mut self, set: &Set<'a, F>) -> ServerResult<()> {
        if let Some(out) = &mut self.out {
            set.scope.check_kept(out).map_err(|err| *err)?;
        }
        if let Some(beside) = &mut self.beside {
            set.scope.check_kept(beside).map_err(|err| *err)?;
        }
        Ok(())
    }

    /// The text of the object once all of it is there.
    #[inline]
    fn finish<F: Form>(&mut self, set: &Set<'a, F>) -> ServerResult<Value> {
        let out = self.out.take().unwrap_or_default();
        // All of it was copied.
        if let Some(beside) = self.beside.take() {
            beside.keep_memory();
        }
        set.scope.finish(out)
    }

    /// Goes on with the text after one of the fields in it had to wait, up to the next
    /// one that does.
    #[inline(never)]
    fn write_straight<F: Form>(
        &mut self,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> ServerResult<Begun> {
        let mut left = Left {
            fields: after(&set.plan.fields, self.begun),
            contexts: after(contexts, self.passed),
        };
        let mut out = self.out.take().unwrap_or_default();
        let waker = next.waker(LateFields::places(self.late.as_ref()));
        let begun = left
            .write(waker, set, &mut out, &mut self.late)
            .map_err(|err| *err)?;
        self.out = Some(out);
        match begun {
            Begun::Waits => self.go_on_at(&left, set, contexts),
            Begun::All => self.step = Step::WaitLate,
        }
        Ok(begun)
    }

    /// Notes what comes after a field of the text that has to wait.
    fn go_on_at<F: Form>(
        &mut self,
        left: &Left<'a>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) {
        self.begun = before(&set.plan.fields, &left.fields);
        self.passed = before(contexts, &left.contexts);
    }

    /// Polls a field that has a place in the text, and fills it.
    fn poll_late(
        &mut self,
        at: usize,
        cx: &mut std::task::Context<'_>,
        scope: &WriteScope<'a>,
    ) -> ServerResult<Turn> {
        let Some(LateFields { waits, kept }) = &mut self.late else {
            return Ok(Turn::Not);
        };
        let Some(field) = &mut waits[at] else {
            return Ok(Turn::Not);
        };
        // What is in it may be as deep as the query, so the rest is not in this frame.
        let Resolver::Whole(future) = &mut field.resolver else {
            // What it gives early is kept already.
            let polled = field.resolver.poll_called(cx, scope, kept)?;
            return self.fill(at, polled.map(Some), scope);
        };
        let (future, waited) = future.to_poll();
        let polled = Pin::new(future).poll(cx);
        if polled.is_ready() {
            waited.done();
        } else if let Some(waited) = waited.may_have_text(scope.query_env) {
            return self.fill_early(at, waited, scope);
        }
        self.fill(at, polled?, scope)
    }

    /// Puts the value of a field in its place, if it has one.
    #[inline]
    fn fill(
        &mut self,
        at: usize,
        polled: Poll<Option<Value>>,
        scope: &WriteScope<'_>,
    ) -> ServerResult<Turn> {
        let Poll::Ready(value) = polled else {
            return Ok(Turn::Waits);
        };
        let field = self.late.as_mut().and_then(|late| late.waits[at].take());
        let Some(field) = field else {
            return Ok(Turn::Not);
        };
        if let Some(out) = &mut self.out {
            out.fill(field.hole, value.unwrap_or_default());
            scope.check(out).map_err(|err| *err)?;
        }
        Ok(Turn::Done)
    }

    /// Puts the text of a field in its place, if it is there and the field is not done.
    #[cold]
    #[inline(never)]
    fn fill_early(
        &mut self,
        at: usize,
        waited: Waited<FieldValue>,
        scope: &WriteScope<'a>,
    ) -> ServerResult<Turn> {
        let Some((text, stays)) = waited.text(scope.query_env) else {
            return Ok(Turn::Waits);
        };
        let Some(LateFields { waits, kept }) = &mut self.late else {
            return Ok(Turn::Not);
        };
        let Some(field) = waits[at].take() else {
            return Ok(Turn::Not);
        };
        field.resolver.keep(scope.query_env, stays, kept);
        let text = text?.unwrap_or_default();
        if let Some(out) = &mut self.out {
            out.fill(field.hole, text);
            scope.check(out).map_err(|err| *err)?;
        }
        Ok(Turn::Done)
    }

    /// Writes what the resolver of a slot returned, if it is a plain value, and that of
    /// the next field that needs one.
    #[inline]
    fn write_next<F: Form>(
        &mut self,
        at: usize,
        result: &Result<Returned<'a>, Error>,
        set: &Set<'a, F>,
    ) -> ServerResult<WroteNext> {
        if at != self.next as usize || self.stopped {
            return Ok(WroteNext::Not);
        }
        // There is no text before there is a value for it.
        let out = self
            .out
            .get_or_insert_with(|| text_of(set.plan, &set.scope));
        if let Ok(returned) = result
            && let Some(planned) = set.next_with_slot(&mut self.written, out)
        {
            let mark = out.mark();
            begin_field(planned, out);
            let next = if write_leaf(&returned.0, &set.scope, out) {
                WroteNext::Plain
            } else if write_kept(&returned.0, &set.scope, out) {
                WroteNext::Kept
            } else {
                out.rollback(mark);
                return Ok(WroteNext::Not);
            };
            set.scope.check(out).map_err(|err| *err)?;
            self.slots[at] = Slot::Written;
            self.next += 1;
            self.written += 1;
            return Ok(next);
        }
        Ok(WroteNext::Not)
    }

    /// Polls the resolver in a slot, if there is one. `false` if it has to wait.
    ///
    /// What it gives goes into the text if every field before it is there. If not,
    /// its value is kept until they are.
    fn poll_slot<F: Form>(
        &mut self,
        at: usize,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<bool> {
        let Slot::Open(resolver) = &mut self.slots[at] else {
            return Ok(true);
        };
        // This is polled here, as what is in it may be as deep as the query: no more
        // than needed is to be on the stack below it.
        let Resolver::Whole(future) = resolver else {
            return self.poll_plain(at, cx, set);
        };
        let (future, waited) = future.to_poll();
        let Poll::Ready(value) = Pin::new(future).poll(cx) else {
            return match waited.may_have_text(set.scope.query_env) {
                Some(waited) => self.take_early(at, waited, cx, set),
                None => Ok(false),
            };
        };
        waited.done();
        self.take_in(at, Came::Value(value?.unwrap_or_default()), cx, set)
    }

    /// Takes the text of the field in a slot, if it is there and the field is not done.
    /// `false` if it has to wait.
    #[cold]
    #[inline(never)]
    fn take_early<F: Form>(
        &mut self,
        at: usize,
        waited: Waited<FieldValue>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<bool> {
        let Some((text, stays)) = waited.text(set.scope.query_env) else {
            return Ok(false);
        };
        if let Slot::Open(left) = std::mem::replace(&mut self.slots[at], Slot::Written) {
            let late = self.late.get_or_insert_default();
            left.keep(set.scope.query_env, stays, &mut late.kept);
        }
        self.take_in(at, Came::Value(text?.unwrap_or_default()), cx, set)
    }

    /// [`Fields::poll_slot`] for a field that has nothing but a resolver.
    #[inline]
    fn poll_plain<F: Form>(
        &mut self,
        at: usize,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<bool> {
        let Slot::Open(Resolver::Called(future, plain)) = &mut self.slots[at] else {
            return Ok(true);
        };
        let Poll::Ready(result) = Pin::new(future).poll(cx) else {
            return Ok(false);
        };
        let plain = *plain;
        // Most often it is the next one, with a plain value.
        match self.write_next(at, &result, set)? {
            WroteNext::Plain => {
                std::mem::forget(result);
                Ok(true)
            }
            WroteNext::Kept => Ok(true),
            WroteNext::Not => self.take_in(at, Came::Returned(result, plain), cx, set),
        }
    }

    /// Puts what the resolver of a slot gave where it belongs. `false` if something
    /// in it has to wait.
    #[inline(never)]
    fn take_in<F: Form>(
        &mut self,
        at: usize,
        came: Came<'a>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<bool> {
        let left = if self.write_until(at, set) {
            self.write_came(came, cx, set)?
        } else if came.is_leaf() {
            let out = beside(&mut self.beside, set.plan, &set.scope);
            let from = out.mark();
            let left = came.write(&set.scope, out)?;
            let left = poll_left(left, cx, set.scope.query_env, out, &mut self.late)?;
            if left.is_none() {
                set.scope.check(out).map_err(|err| *err)?;
                self.slots[at] = Slot::Beside(from, out.mark());
                return Ok(true);
            }
            out.rollback(from);
            left
        } else {
            let late = self.late.get_or_insert_default();
            match came.keep(cx, &set.scope, &mut late.kept)? {
                Ok(value) => {
                    let kept = set.scope.keep(value).map_err(|err| *err)?;
                    self.slots[at] = Slot::Done(kept);
                    return Ok(true);
                }
                Err(left) => Some(left),
            }
        };
        if let Some(left) = left {
            self.slots[at] = Slot::Open(left);
            return Ok(false);
        }
        self.slots[at] = Slot::Written;
        self.next += 1;
        self.written += 1;
        Ok(true)
    }

    /// Writes the fields before the one with this slot. `false` if one of them is
    /// not there yet.
    fn write_until<F: Form>(&mut self, at: usize, set: &Set<'a, F>) -> bool {
        // Without a value to write there must not be a text either: an object
        // that waits for all of its fields is no more than their futures.
        if self.stopped
            || (at != self.next as usize
                && matches!(self.slots[self.next as usize], Slot::Open(..)))
        {
            return false;
        }
        let mut out = self
            .out
            .take()
            .unwrap_or_else(|| text_of(set.plan, &set.scope));
        while let Some(planned) = set.plan.fields.get(self.written as usize) {
            if at == self.next as usize && Self::has_slot(set, planned) {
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
    fn write_field<F: Form>(
        &mut self,
        set: &Set<'a, F>,
        planned: &PlannedField,
        out: &mut JsonWriter,
    ) -> Option<bool> {
        if Self::has_slot(set, planned) {
            let slot = &mut self.slots[self.next as usize];
            match slot {
                Slot::Done(_) => {
                    if let Slot::Done(kept) = std::mem::replace(slot, Slot::Written) {
                        kept.put(out);
                    }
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
    fn write_came<F: Form>(
        &mut self,
        came: Came<'a>,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<Option<Resolver<'a>>> {
        let (Some(mut out), Some(planned)) =
            (self.out.take(), set.plan.fields.get(self.written as usize))
        else {
            return Ok(None);
        };
        let mark = out.mark();
        begin_field(planned, &mut out);
        let left = came.write(&set.scope, &mut out)?;
        let left = poll_left(left, cx, set.scope.query_env, &mut out, &mut self.late)?;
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

    /// Makes the slots, and polls their resolvers for the first time, up to the next one
    /// that has to wait. `contexts` are those of the plain fields, in order, or none of
    /// them are there: then these fields are resolved like the others.
    #[inline]
    fn start<F: Form>(
        &mut self,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> ServerResult<Begun> {
        loop {
            match Lender::with(|lender| self.start_some(lender, next, set, contexts))? {
                Progress::Waits => return Ok(Begun::Waits),
                Progress::All => return Ok(Begun::All),
                Progress::Poll(at) => {
                    let mut cx = std::task::Context::from_waker(next.waker(at));
                    if !self.poll_slot(at, &mut cx, set)? {
                        return Ok(Begun::Waits);
                    }
                }
            }
        }
    }

    /// The same up to a field that may have others in it. That is polled by who calls this:
    /// what all other fields need is not to be on the stack below it.
    #[inline(never)]
    fn start_some<F: Form>(
        &mut self,
        lender: Lender<'_>,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> ServerResult<Progress> {
        let mut fields = after(&set.plan.fields, self.begun);
        let mut contexts_left = after(contexts, self.passed);
        if self.begun == 0 {
            self.slots = self.together.row(slots_of(set.plan, set.each));
        }
        while let Some(planned) = fields.next() {
            let at = self.slots.len();
            let started = match self.start_slot(lender, next, set, planned, &mut contexts_left)? {
                Start::Not => continue,
                Start::Waits => Progress::Waits,
                Start::Came(came) => {
                    let mut cx = std::task::Context::from_waker(next.waker(at));
                    if self.take_in(at, came, &mut cx, set)? {
                        continue;
                    }
                    Progress::Waits
                }
                Start::Poll => Progress::Poll(at),
            };
            self.begun = before(&set.plan.fields, &fields);
            self.passed = before(contexts, &contexts_left);
            return Ok(started);
        }
        self.step = Step::StartHeld;
        self.begun = 0;
        self.passed = 0;
        Ok(Progress::All)
    }

    /// Makes the slot of a field, if it is to have one, and calls its resolver.
    // This is apart for the reason that `Set::write_now` is.
    #[inline]
    fn start_slot<F: Form>(
        &mut self,
        lender: Lender<'_>,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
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
                let out = beside(&mut self.beside, set.plan, &set.scope);
                let from = out.mark();
                write_quick::<F>(&set.object, planned, slot, &set.scope, &ctx, out)
                    .map_err(|err| *err)?;
                if set.plan.is_checked {
                    set.scope.check(out).map_err(|err| *err)?;
                }
                Slot::Beside(from, out.mark())
            }
            _ => match set.begin(planned, contexts) {
                Begin::Plain(object, slot, plain) => {
                    let waker = next.waker(self.slots.len());
                    let mut cx = std::task::Context::from_waker(waker);
                    let together = (&mut self.together, lender);
                    match call_plain::<F>(object, slot, plain, &mut cx, together)? {
                        Err(future) => {
                            let resolver = Resolver::Called(future, plain);
                            self.slots.push(Slot::Open(resolver));
                            return Ok(Start::Waits);
                        }
                        Ok(came) => {
                            let at = self.slots.len();
                            self.slots.push(Slot::Written);
                            let wrote = match &came {
                                Came::Returned(result, _) => self.write_next(at, result, set)?,
                                Came::Value(_) => WroteNext::Not,
                            };
                            match wrote {
                                WroteNext::Plain => std::mem::forget(came),
                                WroteNext::Kept => {}
                                WroteNext::Not => return Ok(Start::Came(came)),
                            }
                            return Ok(Start::Not);
                        }
                    }
                }
                Begin::Whole(future) => {
                    self.slots.push(Slot::Open(Resolver::Whole(future)));
                    return Ok(Start::Poll);
                }
            },
        };
        self.slots.push(slot);
        Ok(Start::Not)
    }

    /// Resolves the fields that the object holds and that are not in the text yet, up to
    /// the next one that has to wait.
    #[inline(always)]
    fn start_held<F: Form>(
        &mut self,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<Begun> {
        let mut fields = after(&set.plan.fields, self.begun);
        while self.held > 0
            && let Some(planned) = fields.next()
        {
            if !Self::has_slot(set, planned) {
                continue;
            }
            let at = self.passed as usize;
            self.passed += 1;
            if let (Source::Nested(slot), Slot::Held) = (planned.source, &self.slots[at]) {
                self.held -= 1;
                self.slots[at] = self.held_slot(set, planned, slot);
                let mut cx = std::task::Context::from_waker(next.waker(at));
                if !self.poll_slot(at, &mut cx, set)? {
                    self.begun = before(&set.plan.fields, &fields);
                    return Ok(Begun::Waits);
                }
            }
        }
        self.step = Step::Wait;
        Ok(Begun::All)
    }

    /// Writes a field the object holds beside the text, or starts its resolver
    /// if it has to wait.
    fn held_slot<F: Form>(
        &mut self,
        set: &Set<'a, F>,
        planned: &'a PlannedField,
        slot: u16,
    ) -> Slot<'a> {
        let out = beside(&mut self.beside, set.plan, &set.scope);
        let from = out.mark();
        if set.write_held(planned, slot, out) {
            Slot::Beside(from, out.mark())
        } else {
            out.rollback(from);
            Slot::Open(Resolver::Whole(set.resolve(planned)))
        }
    }

    /// Writes the rest of the object once the values of its slots are there, up to the next
    /// field that has to wait even so.
    #[inline(never)]
    fn write_rest<F: Form>(
        &mut self,
        next: &mut Next<'_>,
        set: &Set<'a, F>,
    ) -> ServerResult<Begun> {
        let plan = set.plan;
        let mut out = self.out.take().unwrap_or_else(|| text_of(plan, &set.scope));
        while let Some(planned) = plan.fields.get(self.written as usize) {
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
            let resolver = Begin::Whole(set.resolve(planned));
            let waker = next.waker(LateFields::places(self.late.as_ref()));
            let waits = start_late(waker, set, resolver, &mut out, &mut self.late)?;
            self.next += u32::from(Self::has_slot(set, planned));
            self.written += 1;
            if waits {
                self.out = Some(out);
                return Ok(Begun::Waits);
            }
        }
        self.step = Step::WaitLate;
        end_object(plan, &mut out);
        note_size(plan, out.len());
        self.out = Some(out);
        Ok(Begun::All)
    }

    /// Whether [`Fields::start`] made a slot for the field.
    fn has_slot<F: Form>(set: &Set<'a, F>, planned: &PlannedField) -> bool {
        match planned.source {
            Source::Typename => false,
            Source::Now(_) => set.apart(planned),
            _ => true,
        }
    }
}

/// The fields of an object that have a slot, for the [`SideBySide`] that says when they
/// have a turn.
struct Slots<'f, 'a, F: Form> {
    fields: &'f mut Fields<'a>,
    set: &'f Set<'a, F>,
    contexts: &'a [Context<'a>],
}

impl<'a, F: Form> Children for Slots<'_, 'a, F> {
    type Error = ServerError;
    type Round = ();

    fn there(&self) -> Range<usize> {
        self.fields.next as usize..self.fields.slots.len()
    }

    #[inline]
    fn begin(&mut self, next: &mut Next<'_>, (): &mut ()) -> ServerResult<Begun> {
        let (fields, set) = (&mut *self.fields, self.set);
        if fields.step == Step::Start
            && let Begun::Waits = fields.start(next, set, self.contexts)?
        {
            return Ok(Begun::Waits);
        }
        // If nothing waits, these are written with the rest.
        if fields.step == Step::StartHeld && next.others_wait && fields.held > 0 {
            return fields.start_held(next, set);
        }
        Ok(Begun::All)
    }

    #[inline]
    fn go_on(&mut self, at: usize, cx: &mut std::task::Context<'_>) -> ServerResult<Turn> {
        if !matches!(self.fields.slots[at], Slot::Open(_)) {
            return Ok(Turn::Not);
        }
        let is_done = self.fields.poll_slot(at, cx, self.set)?;
        Ok(if is_done { Turn::Done } else { Turn::Waits })
    }
}

/// The same for those that have a place in the text.
struct Places<'f, 'a, F: Form> {
    fields: &'f mut Fields<'a>,
    set: &'f Set<'a, F>,
    contexts: &'a [Context<'a>],
}

impl<'a, F: Form> Children for Places<'_, 'a, F> {
    type Error = ServerError;
    type Round = ();

    fn there(&self) -> Range<usize> {
        0..LateFields::places(self.fields.late.as_ref())
    }

    #[inline]
    fn begin(&mut self, next: &mut Next<'_>, (): &mut ()) -> ServerResult<Begun> {
        if self.fields.step == Step::Straight {
            self.fields.write_straight(next, self.set, self.contexts)
        } else {
            self.fields.write_rest(next, self.set)
        }
    }

    #[inline]
    fn go_on(&mut self, at: usize, cx: &mut std::task::Context<'_>) -> ServerResult<Turn> {
        self.fields.poll_late(at, cx, &self.set.scope)
    }
}

/// The fields of an object that are not in the text yet, and the contexts of the plain
/// ones.
struct Left<'a> {
    fields: std::slice::Iter<'a, PlannedField>,
    contexts: std::slice::Iter<'a, Context<'a>>,
}

impl<'a> Left<'a> {
    /// Writes them up to the first one that has to wait, which gets a place in the text,
    /// or up to the end of the object.
    #[cfg_attr(not(unoptimized), inline(always))]
    fn write<F: Form>(
        &mut self,
        waker: &Waker,
        set: &Set<'a, F>,
        out: &mut JsonWriter,
        late: &mut Option<LateFields<'a>>,
    ) -> Result<Begun, Box<ServerError>> {
        if set.each {
            self.write_apart(waker, set, out, late)
        } else {
            self.write_fields::<F, false>(waker, set, out, late)
        }
    }

    /// The same for an object of which some fields go through their resolvers although it
    /// holds them. It is only written like this once a request has a lot that waits.
    #[cold]
    #[inline(never)]
    fn write_apart<F: Form>(
        &mut self,
        waker: &Waker,
        set: &Set<'a, F>,
        out: &mut JsonWriter,
        late: &mut Option<LateFields<'a>>,
    ) -> Result<Begun, Box<ServerError>> {
        self.write_fields::<F, true>(waker, set, out, late)
    }

    // `EACH` is `Set::each`: to ask for it at every field shows in a list of small objects.
    #[cfg_attr(not(unoptimized), inline(always))]
    fn write_fields<F: Form, const EACH: bool>(
        &mut self,
        waker: &Waker,
        set: &Set<'a, F>,
        out: &mut JsonWriter,
        late: &mut Option<LateFields<'a>>,
    ) -> Result<Begun, Box<ServerError>> {
        let (plan, scope) = (set.plan, &set.scope);
        for planned in self.fields.by_ref() {
            if plan.is_checked {
                scope.check(out)?;
            }
            let resolver = if EACH && planned.source != Source::Typename && set.apart(planned) {
                begin_field(planned, out);
                Begin::Whole(set.resolve(planned))
            } else if set.write_now(planned, out)? {
                continue;
            } else {
                set.begin(planned, &mut self.contexts)
            };
            if start_late(waker, set, resolver, out, late).map_err(Box::new)? {
                // Another object may do this too, and then it is one of the two.
                let waits = u32::try_from(LateFields::places(late.as_ref())).unwrap_or(u32::MAX);
                if waits > plan.waits.load(Ordering::Relaxed) {
                    plan.waits.store(waits, Ordering::Relaxed);
                }
                return Ok(Begun::Waits);
            }
        }
        end_object(plan, out);
        let around = if set.ctx.path_node.is_none() {
            AROUND
        } else {
            0
        };
        note_size(plan, out.len() + around);
        Ok(Begun::All)
    }
}

/// Writes what a resolver returns, or leaves a place for it. Says whether it did that.
// What waits is not returned: the caller would copy it before it asks if there is any.
fn start_late<'a, F: Form>(
    waker: &Waker,
    set: &Set<'a, F>,
    resolver: Begin<'a, F>,
    out: &mut JsonWriter,
    late: &mut Option<LateFields<'a>>,
) -> ServerResult<bool> {
    let mut cx = std::task::Context::from_waker(waker);
    let left = match resolver {
        Begin::Plain(object, slot, plain) => {
            start_plain::<F>(object, slot, plain, &mut cx, &set.scope, out)?
        }
        Begin::Whole(future) => Some(Resolver::Whole(future)),
    };
    if left.is_none() {
        return Ok(false);
    }
    let left = poll_left(left, &mut cx, set.scope.query_env, out, late)?;
    if left.is_none() {
        return Ok(false);
    }
    Ok(late.get_or_insert_default().wait(left, out))
}

/// An object with fields that wait, or may have to.
struct Open<'a> {
    /// Dropped before the level.
    fields: Fields<'a>,
    level: SideBySide<'a>,
}

impl Drop for Open<'_> {
    #[inline]
    fn drop(&mut self) {
        self.level.requested().let_go(&mut self.fields.memory);
    }
}

impl<'a> Open<'a> {
    /// For one that has so many `bytes` next to this.
    #[inline]
    fn new(scope: &WriteScope<'a>, order: Order, bytes: usize) -> Self {
        let requested = scope.requested();
        Self {
            fields: Fields::new(requested.hold(size_of::<Self>() + bytes)),
            level: SideBySide::new(requested, Siblings::Fields, order),
        }
    }

    // Not in `resolve_object`, where an object that has none would pay for what this needs.
    #[inline(never)]
    fn poll<F: Form>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> Poll<ServerResult<Value>> {
        #[cfg(feature = "incremental-delivery")]
        if may_have_text(set.scope.query_env) {
            return self.poll_until(cx, set, contexts);
        }
        self.fields.poll(cx, &mut self.level, set, contexts)
    }

    /// The same for an object that may give its text before all of it is done.
    #[cfg(feature = "incremental-delivery")]
    #[inline(never)]
    fn poll_until<F: Form>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        set: &Set<'a, F>,
        contexts: &'a [Context<'a>],
    ) -> Poll<ServerResult<Value>> {
        if let Some(left) = self.fields.late.as_mut().and_then(|late| late.kept.whole()) {
            return left.as_mut().poll(cx).map(|()| Ok(Value::Null));
        }
        let mut polled = self.fields.poll(cx, &mut self.level, set, contexts);
        self.stay(&mut polled, set);
        polled
    }

    /// Gives the text, and goes on with what is left if there is any.
    #[cfg(feature = "incremental-delivery")]
    #[cold]
    #[inline(never)]
    fn stay<F: Form>(&mut self, polled: &mut Poll<ServerResult<Value>>, set: &Set<'a, F>) {
        let Poll::Ready(Ok(value)) = polled else {
            return;
        };
        let late = self.fields.late.get_or_insert_default();
        let kept = std::mem::take(&mut late.kept);
        let groups = set.plan.groups();
        if groups.is_empty() && kept.is_empty() {
            return;
        }
        let (env, path) = (set.scope.query_env, set.ctx.path_node.as_ref());
        let mut at_end = Reserved::new(env.meter(), &env.limits);
        let more = match groups {
            [] => 0,
            _ => note_told(env, &mut at_end, path, set.plan.labels(), groups),
        };
        let left = stay_object::<F>(set.ctx, set.object, groups, kept, (more, at_end));
        late.kept.set_whole(left);
        leave(set.scope.query_env, std::mem::take(value));
        *polled = Poll::Pending;
    }
}

/// Goes over the fields once, and writes all that is there. None of them is expected to
/// wait, and there is nothing for those that do before the first one does.
#[inline]
fn write_at_once<'a, F: Form>(
    cx: &mut std::task::Context<'_>,
    set: &Set<'a, F>,
    order: Order,
    contexts: &'a [Context<'a>],
    open: &mut Option<Open<'a>>,
) -> Poll<ServerResult<Value>> {
    let mut left = Left {
        fields: set.plan.fields.iter(),
        contexts: contexts.iter(),
    };
    let mut out = text_of(set.plan, &set.scope);
    let mut late = None;
    match left
        .write(cx.waker(), set, &mut out, &mut late)
        .map_err(|err| *err)?
    {
        #[cfg(feature = "incremental-delivery")]
        Begun::All if may_have_text(set.scope.query_env) => {
            stay_at_once(set, contexts, (open, order), (&mut out, &mut late))
        }
        Begun::All => Poll::Ready(set.scope.finish(out)),
        Begun::Waits => open_at(cx, set, contexts, (open, order), (out, late), &left),
    }
}

/// What becomes of an object that has all of its text, if some of it may be left. Only what
/// stays is in `late` by then. Both are borrowed, so that nothing is moved for the objects
/// that do not come here.
#[cfg(feature = "incremental-delivery")]
#[cold]
#[inline(never)]
fn stay_at_once<'a, F: Form>(
    set: &Set<'a, F>,
    contexts: &'a [Context<'a>],
    (open, order): (&mut Option<Open<'a>>, Order),
    (out, late): (&mut JsonWriter, &mut Option<LateFields<'a>>),
) -> Poll<ServerResult<Value>> {
    let value = set
        .scope
        .finish(std::mem::replace(out, JsonWriter::with_capacity(0)))?;
    if late.as_ref().is_none_or(|late| late.kept.is_empty()) && set.plan.groups().is_empty() {
        return Poll::Ready(Ok(value));
    }
    let open = open.insert(Open::new(&set.scope, order, size_of_val(contexts)));
    open.fields.late = late.take();
    let mut polled = Poll::Ready(Ok(value));
    open.stay(&mut polled, set);
    polled
}

/// Goes on with the first field that has to wait after all.
#[inline(never)]
fn open_at<'a, F: Form>(
    cx: &mut std::task::Context<'_>,
    set: &Set<'a, F>,
    contexts: &'a [Context<'a>],
    (open, order): (&mut Option<Open<'a>>, Order),
    (out, late): (JsonWriter, Option<LateFields<'a>>),
    left: &Left<'a>,
) -> Poll<ServerResult<Value>> {
    // Here, so that an object of which nothing waits has nothing to do with it.
    let open = open.insert(Open::new(&set.scope, order, size_of_val(contexts)));
    let Open { fields, level, .. } = open;
    fields.step = Step::Straight;
    fields.out = Some(out);
    fields.late = late;
    fields.go_on_at(left, set, contexts);
    let mut places = Places {
        fields,
        set,
        contexts,
    };
    let polled = level.first_waits(cx, set.scope.limits(), &mut places)?;
    fields.end_poll(polled, set)
}

/// What comes after the first `count` of these.
#[inline]
fn after<T>(all: &[T], count: u32) -> std::slice::Iter<'_, T> {
    all.get(count as usize..).unwrap_or_default().iter()
}

/// How many of these come before what is `left` of them, for [`after`]. It is no more than
/// a query has fields.
#[inline]
fn before<T>(all: &[T], left: &std::slice::Iter<'_, T>) -> u32 {
    (all.len() - left.len()) as u32
}

/// What is left to do for a field after its slot was made.
enum Start<'a> {
    Not,
    /// Its resolver was called and has to wait.
    Waits,
    /// Its resolver was called and gave this.
    Came(Came<'a>),
    /// Its resolver is to be polled.
    Poll,
}

/// An object and the fields that are asked of it.
struct Set<'a, F: Form> {
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    scope: WriteScope<'a>,
    plan: &'a Plan,
    way: Way<'a>,
    /// Whether fields go through their resolvers although the object holds them: all
    /// of them, or those that extensions are told of.
    each: bool,
    /// Whether it is all of them.
    every: bool,
}

impl<'a, F: Form> Set<'a, F> {
    fn context(&self, planned: &'a PlannedField) -> Context<'a> {
        self.scope.context(self.ctx.path_node.as_ref(), planned)
    }

    /// Whether the field goes through its resolver although the object holds it.
    #[inline(always)]
    fn apart(&self, planned: &PlannedField) -> bool {
        self.each && (self.every || is_told(&self.scope, &self.plan.type_name, planned))
    }

    /// The resolver of a field that has one. `contexts` are those of the plain
    /// fields, in order. When there are none, these are resolved like others.
    // As with `write_leaf`, a call for each field takes longer than this does.
    #[inline(always)]
    fn begin(
        &self,
        planned: &'a PlannedField,
        contexts: &mut std::slice::Iter<'a, Context<'a>>,
    ) -> Begin<'a, F> {
        if let Source::Call(slot) | Source::Ready(slot) = planned.source
            && planned.is_plain()
            && let Some(ctx) = contexts.next()
            && let Some(part) = part_of::<F>(self.object, planned)
        {
            return Begin::Plain(part, slot, Plain { ctx, planned });
        }
        Begin::Whole(self.resolve(planned))
    }

    /// Writes a field, or only its key if there is something to resolve for it. Says which
    /// of them it was: then [`Set::begin`] is next.
    // What resolves it is not returned: the caller would copy it for every field before it
    // asks if there is any.
    // Not inlined without optimizations: its caller would have a large frame then, for all
    // that is in a field.
    #[cfg_attr(not(unoptimized), inline(always))]
    fn write_now(
        &self,
        planned: &'a PlannedField,
        out: &mut JsonWriter,
    ) -> Result<bool, Box<ServerError>> {
        let scope = &self.scope;
        begin_field(planned, out);
        match planned.source {
            Source::Typename => {
                out.string(&self.plan.type_name);
                Ok(true)
            }
            Source::Now(slot) | Source::Nested(slot) => {
                let mark = out.mark();
                if write_held::<F>(&self.object, planned, slot, scope, out) {
                    return Ok(true);
                }
                out.rollback(mark);
                if planned.settled() == Some(true)
                    && let Some(at) = &self.ctx.path_node
                {
                    write_nested::<F>(&self.object, planned, slot, scope, at, out)?;
                    return Ok(true);
                }
                Ok(false)
            }
            Source::Quick(slot) => {
                let ctx = scope.context(self.ctx.path_node.as_ref(), planned);
                write_quick::<F>(&self.object, planned, slot, scope, &ctx, out)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The future that does all there is to do for a field.
    fn resolve(&self, planned: &'a PlannedField) -> FieldFuture<'a> {
        resolve_field(
            F::any(self.object),
            planned,
            self.way,
            self.context(planned),
        )
    }

    fn write_held(&self, planned: &PlannedField, slot: u16, out: &mut JsonWriter) -> bool {
        write_held::<F>(&self.object, planned, slot, &self.scope, out)
    }

    /// Writes the fields that the object holds up to the next one with a slot. `None`
    /// if there is none, or if one of them has to wait.
    #[inline]
    fn next_with_slot(&self, written: &mut u32, out: &mut JsonWriter) -> Option<&'a PlannedField> {
        loop {
            let planned = self.plan.fields.get(*written as usize)?;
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
pub(super) fn write_held<F: Holds>(
    object: &F::Object<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    let view = if planned.parts.is_empty() {
        F::held(*object, slot)
    } else {
        // As in `write_quick`.
        let mut inner = *object;
        if !F::enter_part(&mut inner, planned) {
            return false;
        }
        F::held(inner, slot)
    };
    write_now(view, scope, &planned.field, out)
}

/// Calls the resolver of a [`Source::Quick`] field, and writes what it returns.
/// An error comes with its path. It is reported here if the field may be `null`.
#[inline(always)]
pub(super) fn write_quick<F: Form>(
    object: &F::Object<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    // Neither this nor something to wait for happens to the objects the macros make.
    let part = if planned.parts.is_empty() {
        *object
    } else {
        // Not a variable for both, which would be copied to memory for every field.
        let mut inner = *object;
        if !F::enter_part(&mut inner, planned) {
            return finish_quick(None, planned, scope, ctx, out);
        }
        inner
    };
    let call = F::call(F::near(part), slot, ctx);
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
fn text_of(plan: &Plan, scope: &WriteScope<'_>) -> JsonWriter {
    // A key asks for more room than it takes.
    writer(take_room(&plan.size, scope))
}

fn writer(room: Ahead) -> JsonWriter {
    JsonWriter::with_capacity(room.size() + Key::ROOM)
}

/// The text beside that of an object.
fn beside<'t>(
    text: &'t mut Option<JsonWriter>,
    plan: &Plan,
    scope: &WriteScope<'_>,
) -> &'t mut JsonWriter {
    text.get_or_insert_with(|| writer(take_room(&plan.beside, scope)))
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
/// request with thousands of plans has [`Counters::take_ahead`] for all of them.
#[inline]
fn take_room(size: &AtomicUsize, scope: &WriteScope<'_>) -> Ahead {
    let room = room_of(size, scope);
    if room.size() > LEAST_ROOM {
        size.store((room.size() / 2).max(LEAST_ROOM), Ordering::Relaxed);
    }
    room
}

/// As much as the last ones took, or [`LEAST_ROOM`] for a request that took too much for
/// this reason already.
#[inline]
fn room_of(size: &AtomicUsize, scope: &WriteScope<'_>) -> Ahead {
    let size = size.load(Ordering::Relaxed);
    scope
        .counters()
        .take_ahead(size, LEAST_ROOM, scope.limits())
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
pub(super) fn write_object_now<F: Form>(
    object: &F::Object<'_>,
    scope: &WriteScope<'_>,
    at: Option<&QueryPathNode<'_>>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> Wrote {
    // An error is reported by the resolver that then runs instead.
    let Ok(plan) = scope.plan::<F>(&field.node.selection_set.node, *object) else {
        return Wrote::Waits;
    };
    with_stack!(plan.nests(), {
        let immediate = plan.immediate.load(Ordering::Relaxed);
        if immediate == IMMEDIATE {
            return match F::as_held(*object) {
                Some(object) => write_all_held::<false, OfHeld>(&object, plan, scope, out),
                None => write_all_held::<false, F>(object, plan, scope, out),
            };
        }
        // Only one more for a plan with resolvers to call.
        if immediate != NOT_IMMEDIATE {
            return match F::as_held(*object) {
                Some(object) if immediate == IMMEDIATE_NUMBERS => {
                    write_rows::<false>(object, plan, scope, out)
                }
                Some(object) if immediate == IMMEDIATE_MIXED => {
                    write_rows::<true>(object, plan, scope, out)
                }
                Some(object) => write_all_held::<true, OfHeld>(&object, plan, scope, out),
                None => write_all_held::<true, F>(object, plan, scope, out),
            };
        }
        let written = match at {
            // Once a resolver was called there is no way back, so this is only
            // for objects in which nothing has to wait.
            Some(at) if plan.settled() == Some(true) => {
                if plan.is_checked {
                    write_calls::<true, F>(object, plan, scope, at, out)
                } else {
                    write_calls::<false, F>(object, plan, scope, at, out)
                }
            }
            _ => return Wrote::Waits,
        };
        match written {
            Ok(()) => Wrote::Done,
            Err(err) => Wrote::Failed(err),
        }
    })
}

/// Writes an object that holds all of its fields. `CHECK` is
/// [`Plan::is_checked`].
fn write_all_held<const CHECK: bool, F: Holds>(
    object: &F::Object<'_>,
    plan: &Plan,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> Wrote {
    let waits = || {
        plan.immediate.store(NOT_IMMEDIATE, Ordering::Relaxed);
        Wrote::Waits
    };
    // Fields of one part are mostly next to each other.
    let mut part = *object;
    for planned in &plan.fields {
        if CHECK && let Err(err) = scope.check(out) {
            return Wrote::Failed(err);
        }
        begin_field(planned, out);
        if planned.moves {
            match part_of::<F>(*object, planned) {
                Some(of) => part = of,
                None => return waits(),
            }
        }
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) | Source::Nested(slot)
                if write_now(F::held(part, slot), scope, &planned.field, out) => {}
            _ => return waits(),
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// Fields of an object that holds them, and `__typename`.
struct RowFields<'s, 'a> {
    reader: Reader<'a>,
    fields: std::slice::Iter<'s, PlannedField>,
    type_name: &'s str,
}

impl<'s> TextRow<'s, { Key::ROOM }> for RowFields<'s, '_> {
    type Value = &'s PlannedField;

    #[inline(always)]
    fn next(&mut self) -> Option<(&'s [u8; Key::ROOM], usize, &'s PlannedField)> {
        let planned = self.fields.next()?;
        let (key, len) = planned.key.block()?;
        Some((key, len, planned))
    }

    #[inline(always)]
    fn write<S: Spot>(&self, planned: &'s PlannedField, spot: S) -> S::Put {
        match planned.source {
            Source::Now(slot) => self.reader.write(slot, spot),
            Source::Typename => write_type_name(self.type_name, spot),
            _ => spot.none(),
        }
    }
}

/// Not in the loop over a row, which has a string written at one place then.
#[inline(never)]
fn write_type_name<S: Spot>(name: &str, spot: S) -> S::Put {
    spot.string(name)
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
    loop {
        if plan.is_checked
            && let Err(err) = scope.check(out)
        {
            return Wrote::Failed(err);
        }
        let mut row = RowFields {
            reader,
            fields: fields.iter(),
            type_name: &plan.type_name,
        };
        let wrote = match MIXED {
            true => out.mixed(fields.len(), &mut row),
            false => out.narrow(fields.len(), &mut row),
        };
        fields = fields.get(wrote..).unwrap_or_default();
        let Some((planned, rest)) = fields.split_first() else {
            break;
        };
        if wrote == JsonWriter::ROW {
            continue;
        }
        // There was no room, or this one is none of these.
        if !write_between(object, planned, plan, scope, out) {
            plan.immediate.store(NOT_IMMEDIATE, Ordering::Relaxed);
            return Wrote::Waits;
        }
        fields = rest;
        if fields.is_empty() {
            break;
        }
    }
    end_object(plan, out);
    Wrote::Done
}

/// Writes a field that is in none of the rows of [`write_rows`]. Not in there, which has
/// less to keep then.
#[inline(never)]
fn write_between(
    object: HeldObject<'_>,
    planned: &PlannedField,
    plan: &Plan,
    scope: &WriteScope<'_>,
    out: &mut JsonWriter,
) -> bool {
    begin_field(planned, out);
    match planned.source {
        Source::Now(slot) => write_now(object.held(slot), scope, &planned.field, out),
        Source::Typename => {
            out.string(&plan.type_name);
            true
        }
        _ => false,
    }
}

/// The same for an object with resolvers to call, in it or in an object that it
/// has. From here on nothing is resolved a second time: what fails is an error.
fn write_calls<const CHECK: bool, F: Form>(
    object: &F::Object<'_>,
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
                if write_held::<F>(object, planned, slot, scope, out) {
                    continue;
                }
                out.rollback(mark);
                write_nested::<F>(object, planned, slot, scope, at, out)?;
            }
            Source::Quick(slot) => {
                ctx.item = &planned.field;
                ctx.path_node = Some(field_path(Some(at), planned));
                write_quick::<F>(object, planned, slot, scope, &ctx, out)?;
            }
            Source::Ready(slot) => write_ready::<F>(object, planned, slot, scope, at, out)?,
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
fn write_nested<F: Form>(
    object: &F::Object<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let ctx = scope.context(Some(at), planned);
    let Some(part) = part_of::<F>(*object, planned) else {
        return write_error(no_value(&ctx), planned, &ctx, out);
    };
    let returned = Returned::view(F::held(part, slot));
    let mark = out.mark();
    match write_settled(&returned, mark, planned, scope, &ctx, out)? {
        None => Ok(()),
        Some(rest) => write_rest(returned, rest, mark, planned, &ctx, out),
    }
}

/// Calls the resolver of a [`Source::Ready`] field, and writes what it returns.
fn write_ready<F: Form>(
    object: &F::Object<'_>,
    planned: &PlannedField,
    slot: u16,
    scope: &WriteScope<'_>,
    at: &QueryPathNode<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let ctx = scope.context(Some(at), planned);
    // It does not happen to the objects the macros make.
    let Some(part) = part_of::<F>(*object, planned) else {
        return write_error(no_value(&ctx), planned, &ctx, out);
    };
    let call = F::call(F::near(part), slot, &ctx);
    let mark = out.mark();
    // It is written from where it is. To move it first takes longer than to look at it.
    let rest = match call.returned() {
        Some(returned) => match write_settled(returned, mark, planned, scope, &ctx, out)? {
            None => {
                call.done();
                return Ok(());
            }
            rest => rest,
        },
        None => None,
    };
    finish_ready(call, rest, mark, planned, &ctx, out)
}

/// The same for a resolver that returned an error, or something with an error in it.
#[cold]
#[inline(never)]
fn finish_ready(
    call: Call<'_>,
    rest: Option<Rest>,
    mark: Mark,
    planned: &PlannedField,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<(), Box<ServerError>> {
    let err = match (call.start(ctx), rest) {
        (Ok(Started::Returned(Ok(returned))), Some(rest)) => {
            return write_rest(returned, rest, mark, planned, ctx, out);
        }
        (Ok(Started::Returned(Err(err))), _) => resolver_error(ctx, err),
        (Err(err), _) => err,
        // Neither happens to the objects the macros make.
        (Ok(Started::Waits(_) | Started::Returned(Ok(_))), _) => no_value(ctx),
    };
    write_error(err, planned, ctx, out)
}

/// Writes a value in which nothing has to wait, from the `mark` on. Says what is left to do
/// if there is an error in it that has to be reported.
fn write_settled(
    returned: &Returned<'_>,
    mark: Mark,
    planned: &PlannedField,
    scope: &WriteScope<'_>,
    ctx: &Context<'_>,
    out: &mut JsonWriter,
) -> Result<Option<Rest>, Box<ServerError>> {
    match write_returned(returned, scope, ctx, out) {
        Err(err) => {
            out.rollback(mark);
            write_error(*err, planned, ctx, out).map(|()| None)
        }
        rest => rest,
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
            let begun = FirstItems {
                out: out.split_off(mark),
                items,
            };
            finish_list(returned, begun, ctx, planned.nullable)
        }
    };
    let mut cx = std::task::Context::from_waker(Waker::noop());
    let (future, waited) = future.to_poll();
    match Pin::new(future).poll(&mut cx) {
        Poll::Ready(value) => {
            waited.done();
            out.put(value.map_err(Box::new)?.unwrap_or_default());
            Ok(())
        }
        Poll::Pending => {
            if let Some(waited) = waited.may_have_text(ctx.query_env) {
                // Not for whoever is polled next.
                drop(waited.text(ctx.query_env));
            }
            write_error(no_value(ctx), planned, ctx, out)
        }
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;

    use crate::{
        EmptySubscription, Object, Schema, ServerResult, Value,
        extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    };

    type Log = Arc<Mutex<Vec<i32>>>;

    struct Things {
        log: Log,
    }

    impl Things {
        async fn note(&self, id: i32) -> i32 {
            self.log.lock().unwrap().push(id);
            tokio::task::yield_now().await;
            self.log.lock().unwrap().push(-id);
            id
        }
    }

    #[Object(internal)]
    impl Things {
        fn held(&self) -> i32 {
            7
        }

        async fn now(&self) -> &str {
            "now"
        }

        async fn later(&self, id: i32) -> i32 {
            self.note(id).await
        }

        async fn fails(&self) -> crate::Result<Option<i32>> {
            tokio::task::yield_now().await;
            Err("no".into())
        }

        async fn inner(&self) -> Things {
            Things {
                log: self.log.clone(),
            }
        }

        async fn all(&self) -> Vec<Things> {
            let one = || Things {
                log: self.log.clone(),
            };
            vec![one(), one()]
        }
    }

    /// Its fields are resolved one after the other.
    struct Change(Things);

    #[Object(internal)]
    impl Change {
        fn held(&self) -> i32 {
            8
        }

        async fn later(&self, id: i32) -> i32 {
            self.0.note(id).await
        }

        async fn inner(&self) -> &Things {
            &self.0
        }
    }

    /// Told of every field.
    struct Told;

    impl ExtensionFactory for Told {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Self)
        }
    }

    impl Extension for Told {
        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(next.run(ctx, info))
        }
    }

    /// The response, and in which order the resolvers began and ended.
    async fn run(held: Option<usize>, is_told: bool, query: &str) -> (String, Vec<i32>) {
        let log = Log::default();
        let things = || Things { log: log.clone() };
        let mut schema = Schema::build(things(), Change(things()), EmptySubscription);
        if let Some(held) = held {
            schema = schema.limit_held(held);
        }
        if is_told {
            schema = schema.extension(Told);
        }
        let response = schema.finish().unwrap().execute(query).await;
        let errors: Vec<_> = response.errors.iter().map(|err| &err.message).collect();
        let text = format!("{} {errors:?}", response.data);
        let log = log.lock().unwrap().clone();
        (text, log)
    }

    /// An object that is begun when the others have as much memory as they may has the
    /// same in the response. It does not begin a field next to one that waits.
    #[tokio::test]
    async fn an_object_that_does_with_less_is_the_same() {
        let fields = "held a: later(id: 1) now __typename fails b: later(id: 2) \
                      inner { c: later(id: 3) held } all { now d: later(id: 4) }";
        let text = "{held: 7, a: 1, now: \"now\", __typename: \"Things\", fails: null, b: 2, \
                    inner: {c: 3, held: 7}, all: [{now: \"now\", d: 4}, {now: \"now\", d: 4}]} \
                    [\"no\"]";
        let in_turn = [1, -1, 2, -2, 3, -3, 4, -4, 4, -4];
        for is_told in [false, true] {
            for held in [None, Some(0)] {
                let (response, log) = run(held, is_told, &format!("{{ {fields} }}")).await;
                assert_eq!(response, text, "{held:?} {is_told}");
                assert_eq!(
                    log == in_turn,
                    held.is_some(),
                    "{held:?} {is_told}: {log:?}"
                );
                let query = "mutation { a: later(id: 1) held b: later(id: 2) inner { held } }";
                let (response, log) = run(held, is_told, query).await;
                assert_eq!(response, "{a: 1, held: 8, b: 2, inner: {held: 7}} []");
                assert_eq!(log, in_turn[..4], "{held:?} {is_told}");
            }
        }
    }
}
