// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of a request after its first response: the parts of objects with `@defer`,
//! and the items of lists with `@stream`.
//!
//! An object or a list with some of it left gives its text and stays, see
//! [`stage`](super::stage). What comes of it after that goes to the [`Outbox`] of the
//! request.

use std::{
    collections::VecDeque,
    convert::Infallible,
    future::poll_fn,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll},
};

use graphql_turbo_value::{Number, Value as Literal};

use crate::{
    ContextSelectionSet, Name, PathSegment, Positioned, QueryPathNode, QueryPathSegment, Response,
    ServerError, ServerResult, Value,
    budget::side_by_side::{Begins, Futures, Order, Siblings, SideBySide},
    context::QueryEnv,
    delivery::{CompletedPart, DeliveredPart, Delivery, PartContent, PartId, PendingPart},
    parser::{
        __private::plan::{LaterDirective, Part, Plan},
        types::{Directive, Field},
    },
    resolver_utils::{
        container::Form,
        fields::{Owner, resolve_form},
        list::Items,
        pinned::{Pinned, pin},
        stage::{Announced, Early, Left, Rest, Rests, Staged, Text, Waited, give, step_aside},
    },
};

/// What a request has to send after its first response.
#[derive(Default)]
pub(crate) struct Outbox(Mutex<Box<State>>);

#[derive(Default)]
struct State {
    early: Slot,
    next_id: u32,
    /// How many the client was told of that are not completed.
    open: u32,
    /// What it is to be told next.
    notes: Delivery,
}

/// The text of what stays, for whoever polls it. It is there from the end of a poll until
/// that one looks at it, so there is never more than one.
#[derive(Default)]
struct Slot(Option<Early>);

impl Slot {
    fn leave(&mut self, text: Early) {
        debug_assert!(self.0.is_none(), "a text was not taken");
        self.0 = Some(text);
    }

    const fn take(&mut self) -> Option<Early> {
        self.0.take()
    }
}

#[cfg(debug_assertions)]
impl Drop for Slot {
    fn drop(&mut self) {
        let is_empty = self.0.is_none() || std::thread::panicking();
        debug_assert!(is_empty, "a text was not taken");
    }
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, Box<State>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the client of a part or a stream, which [`note_told`] is to have noted. `env` is
    /// that of the outbox.
    fn announce<'a>(
        &'a self,
        env: &'a QueryEnv,
        path: Option<&QueryPathNode<'_>>,
        label: Option<Arc<str>>,
    ) -> Due<'a> {
        let mut segments = Vec::new();
        if let Some(path) = path {
            path.for_each(|segment| {
                segments.push(match segment {
                    QueryPathSegment::Name(name) => PathSegment::Field((*name).to_owned()),
                    QueryPathSegment::Index(index) => PathSegment::Index(*index),
                });
            });
        }
        let mut state = self.lock();
        let id = PartId::new(state.next_id);
        state.next_id += 1;
        state.open += 1;
        state.notes.pending.push(PendingPart {
            id,
            path: segments,
            label,
        });
        Due {
            outbox: self,
            env,
            id,
        }
    }

    /// Only for [`stage`](super::stage), as is the next one.
    pub(super) fn leave_early(&self, text: impl Text) {
        self.lock().early.leave(text.into_early());
    }

    #[cold]
    #[inline(never)]
    pub(super) fn take_early<T: Text>(&self) -> Option<T> {
        self.lock().early.take().and_then(T::from_early)
    }

    /// What to say next, if there is anything. `goes_on` is whether more may come.
    pub(crate) fn take(&self, goes_on: bool) -> Option<Delivery> {
        let mut state = self.lock();
        if state.notes.is_empty() {
            return None;
        }
        let mut delivery = std::mem::take(&mut state.notes);
        delivery.has_next = goes_on && state.open > 0;
        Some(delivery)
    }
}

/// Tells the client of a part or a stream, see [`Outbox::announce`]. `None` if there can be
/// none.
pub(super) fn announce<'a>(
    env: &'a QueryEnv,
    path: Option<&QueryPathNode<'_>>,
    label: Option<Arc<str>>,
) -> Option<Due<'a>> {
    let outbox = env.later.as_deref()?;
    Some(outbox.announce(env, path, label))
}

/// A part or a stream that the client was told of, and that is not completed.
#[must_use]
pub(super) struct Due<'a> {
    outbox: &'a Outbox,
    env: &'a QueryEnv,
    id: PartId,
}

/// What became of a response for one.
#[must_use]
pub(super) enum Settled<'a> {
    Sent(Due<'a>),
    /// It has no data: it failed, or it was more than the limits of the schema allow. The
    /// client has the errors, and nothing else is to come.
    Refused,
}

impl<'a> Due<'a> {
    /// Sends what there is of it. This is the only way to do that.
    pub(super) fn settle(
        self,
        content: impl FnOnce(Value) -> PartContent,
        response: Response,
    ) -> Settled<'a> {
        let Response { data, errors, .. } = response;
        if data == Value::Null {
            self.complete(errors);
            return Settled::Refused;
        }
        let id = self.id;
        self.outbox.lock().notes.incremental.push(DeliveredPart {
            id,
            content: content(data),
            errors,
        });
        Settled::Sent(self)
    }

    /// The same for something of which this is all.
    pub(super) fn settle_all(self, response: Response) {
        if let Settled::Sent(due) = self.settle(PartContent::data, response) {
            due.complete(Vec::new());
        }
    }

    pub(super) fn complete(self, errors: Vec<ServerError>) {
        self.env.counters().give_back(MOST_AT_END, &self.env.limits);
        let mut state = self.outbox.lock();
        state.open -= 1;
        let id = self.id;
        state.notes.completed.push(CompletedPart { id, errors });
    }
}

/// The most that the end of a part or a stream is as JSON, if it ends because of a limit. A
/// part has no other errors then, see [`Answer::finish`](crate::budget::Answer::finish).
const MOST_AT_END: usize = 256;

/// Notes what the client is to be told of the parts with these labels, or of the stream, of
/// what is at `path`. That is done before its text is there, as a response with too much in
/// it is refused before the client is told of anything.
///
/// All that are open when a limit is reached end with the error, so there is room for that
/// from now on. It is given back at the end if there is no such error.
pub(super) fn note_told<'l>(
    env: &QueryEnv,
    path: Option<&QueryPathNode<'_>>,
    labels: impl IntoIterator<Item = Option<&'l str>>,
) {
    const AROUND: usize = r#"{"id":"1000000","path":[]},"#.len()
        + r#"{"id":"1000000","data":},"#.len()
        + r#"{"id":"1000000"},"#.len();
    const LABEL: usize = r#","label":"""#.len();
    let mut each = AROUND + MOST_AT_END;
    if let Some(path) = path {
        path.for_each(|segment| {
            each += match segment {
                QueryPathSegment::Name(name) => name.len() + 3,
                QueryPathSegment::Index(_) => 2,
            }
        });
    }
    for label in labels {
        env.meter()
            .add_bytes(each + label.map_or(0, |label| LABEL + label.len()));
    }
}

/// Something that the client was told of.
pub(super) type Told<'a> = Announced<Left<'a>>;

/// Parts of objects. Each is made when it is its turn.
type Parts<'a> = Box<dyn Iterator<Item = Told<'a>> + Send + 'a>;

/// What there is to go on with.
struct Lefts<'a> {
    parts: Option<Parts<'a>>,
    told: VecDeque<Told<'a>>,
}

impl<'a> Futures for Lefts<'a> {
    type Future = Told<'a>;
    type Value = ();
    type Error = Infallible;

    fn begin(&mut self, _: usize) -> Result<Option<Told<'a>>, Infallible> {
        let part = self.parts.as_mut().and_then(Iterator::next);
        Ok(part.or_else(|| self.told.pop_front()))
    }

    fn may_have_text(&self, waited: Waited<()>) -> Option<Waited<()>> {
        waited.is_over();
        None
    }

    fn keep(
        &mut self,
        _: usize,
        future: Told<'a>,
        waited: Waited<()>,
    ) -> Result<Option<Told<'a>>, Infallible> {
        waited.is_over();
        Ok(Some(future))
    }

    fn take(&mut self, _: usize, (): ()) -> Result<(), Infallible> {
        Ok(())
    }
}

/// All that is left of an object or a list, side by side.
pub(super) struct Later<'a> {
    /// Those that the client was not told of. These are dropped before the level.
    kept: Vec<Rest<Left<'a>>>,
    lefts: Begins<Lefts<'a>>,
    level: SideBySide<'a>,
    env: &'a QueryEnv,
}

impl<'a> Later<'a> {
    /// These count as others of their kind that wait.
    pub(super) fn new(env: &'a QueryEnv, siblings: Siblings) -> Self {
        let lefts = Lefts {
            parts: None,
            told: VecDeque::new(),
        };
        Self {
            kept: Vec::new(),
            lefts: Begins::new(lefts, 0),
            level: SideBySide::new(env.requested(), siblings, Order::Together),
            env,
        }
    }

    pub(super) fn add(&mut self, rest: Rest<impl Into<Left<'a>>>) {
        self.kept.push(rest.any());
    }

    pub(super) fn add_told(&mut self, told: Told<'a>) {
        self.lefts.add(1, &mut self.level).told.push_back(told);
    }

    /// Adds `count` parts. This is to be done once.
    pub(super) fn add_parts(
        &mut self,
        count: usize,
        parts: impl Iterator<Item = Told<'a>> + Send + 'a,
    ) {
        self.lefts.add(count, &mut self.level).parts = Some(Box::new(parts));
    }

    /// Lets each of those that were added tell the client of what is left of it, and goes
    /// on with them after that.
    pub(super) async fn run(mut self) {
        poll_fn(|cx| {
            self.announce(cx);
            Poll::Ready(())
        })
        .await;
        step_aside().await;
        poll_fn(|cx| self.poll(cx)).await;
    }

    /// Lets those that were added since the last time tell the client.
    pub(super) fn announce(&mut self, cx: &mut Context<'_>) {
        for rest in std::mem::take(&mut self.kept) {
            if let Some(told) = rest.announce(cx) {
                self.add_told(told);
            }
        }
    }

    /// It may be polled again once it is done, and goes on if more was added.
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let polled = self.level.poll(cx, &self.env.limits, &mut self.lefts);
        polled.map(|Ok(())| ())
    }
}

/// What is left of an object that gave its text.
pub(super) fn stay_object<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    parts: &'a [Part],
    kept: Rests<'a>,
) -> Pinned<dyn Future<Output = ()> + Send + 'a> {
    pin(async move {
        let env = ctx.query_env;
        let mut later = Later::new(env, Siblings::Fields);
        kept.into_all().for_each(|((), rest)| later.add(rest));
        if !parts.is_empty() {
            let dues = parts
                .iter()
                .filter_map(|part| announce(env, ctx.path_node.as_ref(), part.label.clone()));
            let dues: Vec<_> = dues.collect();
            let parts = parts.iter().zip(dues).map(move |(part, due)| {
                Told::part(pin(resolve_part::<F>(ctx, object, &part.plan, due)))
            });
            later.add_parts(parts.len(), parts);
        }
        later.run().await;
    })
}

/// A part of an object, with a plan of its own.
struct PartOf<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    plan: &'a Plan,
}

impl Owner for PartOf<'_> {
    fn ctx(&self) -> &ContextSelectionSet<'_> {
        self.ctx
    }

    fn end(&self, result: ServerResult<Value>) -> ServerResult<Value> {
        result.map_err(|err| self.ctx.complete_error_path(err))
    }

    fn plan(&self) -> Option<&Plan> {
        Some(self.plan)
    }
}

/// Gives a list with items in it that are not done, and goes on with these.
pub(crate) async fn stay_values(env: &QueryEnv, value: Value, kept: Rests<'_>) -> Value {
    give(env, value).await;
    let mut later = Later::new(env, Siblings::Items);
    kept.into_all().for_each(|((), rest)| later.add(rest));
    later.run().await;
    Value::Null
}

/// The response of a part of the request, which has its own errors.
pub(crate) fn response_of(env: &QueryEnv, result: ServerResult<Value>) -> Response {
    let mut response = match result {
        Ok(value) => Response::new(value),
        Err(err) => {
            env.note_failure(&err);
            Response::from_errors(vec![err])
        }
    };
    let uncounted = response.data.take_uncharged();
    env.finish(&mut response, uncounted);
    response
}

pub(super) async fn resolve_part<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    plan: &'a Plan,
    due: Due<'a>,
) {
    let env = ctx.query_env.part();
    let ctx = ContextSelectionSet {
        query_env: &env,
        ..ctx.clone()
    };
    let owner = PartOf { ctx: &ctx, plan };
    let future = std::pin::pin!(resolve_form::<F, _>(owner, F::near(object), None).inside());
    let (result, rest) = Staged::new(future).first(&env).await;
    let response = response_of(&env, result);
    // Without data there is nothing for the rest to be in.
    let is_there = response.data != Value::Null;
    due.settle_all(response);
    if let Some(rest) = rest.filter(|_| is_there) {
        rest.run().await;
    }
}

/// A list that is sent bit by bit.
pub(super) struct Streamed<'a> {
    pub(super) all: Items<'a>,
    pub(super) initial: usize,
    pub(super) label: Option<&'a str>,
}

impl<'a> Streamed<'a> {
    /// All the items of a list that has `items` in its text.
    pub(super) fn all_of(this: Option<&Self>, items: Items<'a>) -> Items<'a> {
        this.map_or(items, |this| this.all)
    }

    /// Leaves only those of `items` that are in the text of the list, and gives what there
    /// is to know of the others, if there are any. That is on the heap, as the frame of a
    /// list is on the stack below all that is in it.
    #[inline]
    pub(super) fn begin(
        env: &QueryEnv,
        path: Option<&QueryPathNode<'_>>,
        field: Option<&'a Field>,
        items: &mut Items<'a>,
    ) -> Option<Box<Self>> {
        if env.later.is_none() {
            return None;
        }
        Self::first_of(env, path, field?, items)
    }

    #[cold]
    #[inline(never)]
    fn first_of(
        env: &QueryEnv,
        path: Option<&QueryPathNode<'_>>,
        field: &'a Field,
        items: &mut Items<'a>,
    ) -> Option<Box<Self>> {
        let directive = applied(&field.directives, LaterDirective::Stream)?;
        let initial = match initial_count(directive) {
            Some(InitialCount::Literal(initial)) => Some(initial),
            Some(InitialCount::Variable(name)) => env.prepared.count_of(&env.variables, name),
            None => None,
        };
        // The request was refused already if it is no number.
        let initial = initial.unwrap_or(0);
        let all = *items;
        if initial >= all.len() {
            return None;
        }
        *items = all.first(initial);
        let label = label_of(directive);
        note_told(env, path, [label]);
        Some(Box::new(Self {
            all,
            initial,
            label,
        }))
    }
}

/// How many items of a list come first.
pub(crate) enum InitialCount<'a> {
    /// As many as the query says.
    Literal(usize),
    /// What a variable says, which another request may have another value for.
    Variable(&'a Name),
}

/// How many items of a stream come first. `None` if what it says is no number of items.
pub(crate) fn initial_count(directive: &Directive) -> Option<InitialCount<'_>> {
    match directive.get_argument("initialCount").map(|it| &it.node) {
        None => Some(InitialCount::Literal(0)),
        Some(Literal::Number(number)) => count_of(number).map(InitialCount::Literal),
        Some(Literal::Variable(name)) => Some(InitialCount::Variable(name)),
        Some(_) => None,
    }
}

pub(crate) fn count_of(number: &Number) -> Option<usize> {
    usize::try_from(number.as_i64()?).ok()
}

/// The directive of a kind. One whose condition is false is not there any more.
pub(super) fn applied(
    directives: &[Positioned<Directive>],
    kind: LaterDirective,
) -> Option<&Directive> {
    let mut all = directives.iter().map(|directive| &directive.node);
    all.find(|directive| LaterDirective::named(&directive.name.node) == Some(kind))
}

pub(super) fn label_of(directive: &Directive) -> Option<&str> {
    match &directive.get_argument("label")?.node {
        Literal::String(label) => Some(label),
        _ => None,
    }
}

/// Gives the text of a list, and tells the client what is left once it is asked to.
pub(super) async fn stay_list<'a>(
    ctx: &ContextSelectionSet<'a>,
    value: Value,
    streamed: Option<&Streamed<'_>>,
    later: &mut Later<'_>,
) -> Option<Due<'a>> {
    let env = ctx.query_env;
    give(env, value).await;
    let due = streamed
        .and_then(|streamed| announce(env, ctx.path_node.as_ref(), streamed.label.map(Arc::from)));
    poll_fn(|cx| {
        later.announce(cx);
        Poll::Ready(())
    })
    .await;
    step_aside().await;
    due
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ErrorCode,
        budget::{Counters, Meter, Requested, Selected},
        validation::Limits,
    };

    /// Whatever the limits are, and whichever was reached.
    #[test]
    fn there_is_room_for_the_end_of_a_part() {
        let limits = Limits {
            response_bytes: Limits::MOST_BYTES - 1,
            execution_errors: 0,
            looked_at: 0,
            selections: u32::MAX as usize - 1,
            ..Limits::default()
        };
        let mut codes = Vec::new();
        let ways: [fn(Meter<'_>, &Limits); 4] = [
            |meter, _| meter.add_bytes(Limits::MOST_BYTES),
            |meter, limits| {
                meter.add_bytes(Limits::MOST_BYTES - 1);
                meter.counters.add_looked_at(1, limits);
            },
            |meter, _| {
                meter.counters.note_error(&ServerError::new("no", None));
            },
            |meter, limits| {
                let _ = meter.plan(Selected::Fields, usize::MAX, limits);
            },
        ];
        for refuse in ways {
            let (counters, requested) = (Counters::default(), Requested::default());
            refuse(Meter::new(&counters, &requested), &limits);
            let err = counters.check(&limits).unwrap_err();
            codes.extend(err.code);
            let mut delivery = Delivery::default();
            delivery.completed.push(CompletedPart {
                id: PartId::new(u32::MAX),
                errors: vec![err],
            });
            let text = serde_json::to_string(&Response::delivered(delivery)).unwrap();
            assert!(text.len() <= MOST_AT_END, "{text}");
        }
        let expected = [
            ErrorCode::ResponseTooLarge,
            ErrorCode::TooManyLookaheadSelections,
            ErrorCode::TooManyExecutionErrors,
            ErrorCode::TooManySelections,
        ];
        assert_eq!(codes, expected);
    }
}
