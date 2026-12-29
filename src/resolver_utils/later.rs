// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of a request after its first response: the parts of objects with `@defer`,
//! and the items of lists with `@stream`.
//!
//! An object or a list with some of it left gives its text and stays, see
//! [`stage`](super::stage). What comes of it after that goes to the [`outbox`](super::outbox)
//! of the request.

use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    future::poll_fn,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use graphql_turbo_value::{Number, Value as Literal};

use crate::{
    ContextSelectionSet, Name, PathSegment, QueryPathNode, Response, ServerError, ServerResult,
    Value,
    budget::{
        HeldMemory, Reserved,
        side_by_side::{Begins, Futures, Order, Siblings, SideBySide},
    },
    context::QueryEnv,
    error_order,
    parser::{
        __private::plan::{Group, LaterDirective, Plan},
        types::{Directive, Field},
    },
    resolver_utils::{
        container::Form,
        deferred::{applied, label_of},
        fields::{Owner, resolve_form},
        list::Items,
        outbox::{
            DueGroup, DueStream, add_groups, add_stream, note_told, while_wanted, within_groups,
        },
        pinned::{Pinned, pin},
        stage::{Announced, Left, Rest, Rests, Staged, Waited, give, may_have_text, step_aside},
    },
};

pin_project_lite::pin_project! {
    /// A future on the heap, whose memory the request counts.
    pub(super) struct Counted<'a, F> {
        #[pin]
        future: F,
        _memory: Option<HeldMemory<'a>>,
    }
}

impl<'a, F: Future> Counted<'a, F> {
    /// It counts with `more` that it has elsewhere.
    pub(super) fn new(env: &'a QueryEnv, more: usize, future: F) -> Self {
        let memory = env.requested().hold_all(size_of::<Self>() + more);
        Self {
            future,
            _memory: Some(memory),
        }
    }

    /// For one that is made before it is known if anything stays. Few requests leave
    /// anything, and it counts for these only.
    pub(super) fn if_any_stays(env: &'a QueryEnv, more: usize, future: F) -> Self {
        if may_have_text(env) {
            return Self::new(env, more, future);
        }
        Self {
            future,
            _memory: None,
        }
    }
}

impl<F: Future> Future for Counted<'_, F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        self.project().future.poll(cx)
    }
}

/// Something that the [`outbox`](super::outbox) has.
pub(super) type Told<'a> = Announced<Left<'a>>;

/// Groups of fields of objects. Each is made when it is its turn.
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
    /// Those of which the outbox has nothing yet. These are dropped before the level.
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

    pub(super) fn add(&mut self, rest: Rest<Left<'a>>) {
        self.kept.push(rest);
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
    pub(super) async fn run(&mut self) {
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

/// What is left of an object that gave its text. It has `more` memory elsewhere, and room
/// for what its fragments end with.
pub(super) fn stay_object<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    groups: &'a [Group],
    kept: Rests<'a>,
    (more, at_end): (usize, Reserved<'a>),
) -> Pinned<dyn Future<Output = ()> + Send + 'a> {
    // What is in it may be as deep as the query, so what begins it is not on the stack then.
    let rest = async move {
        let _at_end = at_end;
        let mut later = begin_object::<F>(ctx, object, groups, kept);
        later.run().await;
    };
    pin(Counted::new(ctx.query_env, more, rest))
}

#[inline(never)]
fn begin_object<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    groups: &'a [Group],
    kept: Rests<'a>,
) -> Later<'a> {
    let env = ctx.query_env;
    let mut later = Later::new(env, Siblings::Fields);
    kept.into_all().for_each(|((), rest)| later.add(rest));
    if !groups.is_empty() {
        let dues = add_groups(env, ctx.path_node.as_ref(), groups);
        let parts = groups.iter().zip(dues).map(move |(group, due)| {
            let part = resolve_group::<F>(ctx, object, &group.plan, due);
            Told::part(env, pin(part))
        });
        later.add_parts(groups.len(), parts);
    }
    later
}

/// A group of fields of an object, with a plan of its own.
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

/// Resolves a group of fields of an object.
pub(super) async fn resolve_group<'a, F: Form>(
    ctx: &'a ContextSelectionSet<'a>,
    object: F::Object<'a>,
    plan: &'a Plan,
    due: DueGroup<'a>,
) {
    let env = ctx.query_env.part();
    let ctx = in_part(ctx, &env);
    let owner = PartOf { ctx: &ctx, plan };
    let future = std::pin::pin!(resolve_form::<F, _>(owner, F::near(object), None).inside());
    if let Some(told) = finish_group(&env, Staged::new(future), due).await {
        told.run().await;
    }
}

/// The same context in a part, which has an environment of its own.
#[inline(never)]
pub(super) fn in_part<'a>(
    ctx: &ContextSelectionSet<'a>,
    env: &'a QueryEnv,
) -> ContextSelectionSet<'a> {
    ContextSelectionSet {
        query_env: env,
        ..ctx.clone()
    }
}

/// Gives what a group came to, and what is left of it. This is not on the stack any more
/// below that.
async fn finish_group<P>(
    env: &QueryEnv,
    group: Staged<P>,
    due: DueGroup<'_>,
) -> Option<Announced<P>>
where
    P: Future<Output = ServerResult<Value>> + Unpin,
{
    let dues = [due];
    let Some((result, rest)) = while_wanted(&dues, group.first(env)).await else {
        let [due] = dues;
        due.finish(Response::default());
        return None;
    };
    let response = response_of(env, result);
    // Without data there is nothing for the rest to be in.
    let rest = rest.filter(|_| response.data != Value::Null);
    let told = tell(rest, |run| within_groups(&dues, run)).await;
    let [due] = dues;
    due.finish(response);
    told
}

/// Lets what is left of something say what there is in it, before that is finished. `within`
/// is to say what that is.
pub(super) async fn tell<P: Future + Unpin>(
    mut rest: Option<Rest<P>>,
    within: impl Fn(&mut dyn FnMut()),
) -> Option<Announced<P>> {
    rest.as_ref()?;
    poll_fn(|cx| {
        let mut told = None;
        within(&mut || told = rest.take().and_then(|rest| rest.announce(cx)));
        Poll::Ready(told)
    })
    .await
}

/// A list that is sent bit by bit.
pub(super) struct Streamed<'a> {
    pub(super) all: Items<'a>,
    pub(super) initial: usize,
    pub(super) label: Option<&'a str>,
    /// Until all of it is sent, as is the room for what it ends with.
    _memory: HeldMemory<'a>,
    _at_end: Reserved<'a>,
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
        env: &'a QueryEnv,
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
        env: &'a QueryEnv,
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
        // As for an object, see `WriteScope::plan_with_room`.
        if !(env.room_for_parts() > 0 && env.requested().has_room_for(0, &env.limits)) {
            return None;
        }
        *items = all.first(initial);
        let label = label_of(directive);
        let mut at_end = Reserved::new(env.meter(), &env.limits);
        let more = note_told(env, &mut at_end, path, [label].into_iter(), &[]);
        let more = more + size_of::<Self>();
        Some(Box::new(Self {
            all,
            initial,
            label,
            _memory: env.requested().hold_all(more),
            _at_end: at_end,
        }))
    }
}

/// The errors of the items of a stream, which are resolved in any order. Each goes with its
/// item, or with what ends the stream if that is its item. The client has none for an item
/// that it does not get.
pub(super) struct ItemErrors<'a> {
    env: &'a QueryEnv,
    /// Where the number of an item is in a path.
    at: usize,
    /// Those of items that were not sent yet.
    waiting: BTreeMap<usize, Vec<ServerError>>,
}

impl<'a> ItemErrors<'a> {
    /// `env` is what the items are resolved in.
    pub(super) fn new(env: &'a QueryEnv, list: Option<&QueryPathNode<'_>>) -> Self {
        let mut at = 0;
        if let Some(list) = list {
            list.for_each(|_| at += 1);
        }
        Self {
            env,
            at,
            waiting: BTreeMap::new(),
        }
    }

    /// The response for the items up to the one with the number `end`.
    pub(super) fn response_of(&mut self, items: ServerResult<Value>, end: usize) -> Response {
        let mut response = response_of(self.env, items);
        if response.data != Value::Null {
            self.keep_up_to(end, &mut response.errors);
        }
        response
    }

    /// What a stream ends with that has no more items because of an error.
    pub(super) fn at_end(&mut self, error: ServerError) -> Vec<ServerError> {
        let end = self.item_of(&error).map_or(0, |item| item + 1);
        let mut errors = response_of(self.env, Err(error)).errors;
        // There is only one for a limit, which has room for no more.
        if !self.env.counters().is_over(&self.env.limits) {
            self.keep_up_to(end, &mut errors);
        }
        errors
    }

    fn item_of(&self, error: &ServerError) -> Option<usize> {
        match error.path().get(self.at) {
            Some(PathSegment::Index(item)) => Some(*item),
            _ => None,
        }
    }

    /// Leaves the errors of the items before `end`, with those of them that waited.
    fn keep_up_to(&mut self, end: usize, errors: &mut Vec<ServerError>) {
        if errors.is_empty() && self.waiting.is_empty() {
            return;
        }
        for error in std::mem::take(errors) {
            match self.item_of(&error).filter(|item| *item >= end) {
                Some(item) => self.waiting.entry(item).or_default().push(error),
                None => errors.push(error),
            }
        }
        let mut waited = false;
        while let Some(first) = self.waiting.first_entry()
            && *first.key() < end
        {
            errors.append(&mut first.remove());
            waited = true;
        }
        if waited {
            error_order::sort_errors(errors, &self.env.prepared);
        }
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

/// Gives the text of a list, and tells the client what is left once it is asked to.
pub(super) async fn stay_list<'a>(
    ctx: &ContextSelectionSet<'a>,
    value: Value,
    streamed: Option<&Streamed<'_>>,
    later: &mut Later<'_>,
) -> Option<DueStream<'a>> {
    let env = ctx.query_env;
    give(env, value).await;
    let due = streamed.and_then(|streamed| {
        add_stream(env, ctx.path_node.as_ref(), streamed.label.map(Arc::from))
    });
    poll_fn(|cx| {
        later.announce(cx);
        Poll::Ready(())
    })
    .await;
    step_aside().await;
    due
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use futures_util::{FutureExt, StreamExt};

    use crate::{delivery::Delivery, *};

    #[derive(Clone, Copy, SimpleObject)]
    #[graphql(internal, complex)]
    struct Item {
        id: usize,
    }

    #[ComplexObject(internal)]
    impl Item {
        async fn waits(&self) -> usize {
            tokio::task::yield_now().await;
            self.id
        }

        #[graphql(batch)]
        async fn batched(items: &[&Self]) -> Vec<usize> {
            items.iter().map(|item| item.id).collect()
        }

        async fn fails(&self) -> Result<usize> {
            Err("no".into())
        }

        async fn next(&self) -> Item {
            Item { id: self.id + 1 }
        }

        async fn items(&self, count: usize) -> Vec<Item> {
            (0..count).map(|id| Item { id }).collect()
        }
    }

    /// The responses to a query, with so much memory for what waits.
    async fn run(held: Option<usize>, query: &str) -> Vec<Response> {
        let mut schema = Schema::build(Item { id: 0 }, EmptyMutation, EmptySubscription);
        if let Some(held) = held {
            schema = schema.limit_held(held);
        }
        let schema = schema.finish().unwrap();
        let request = Request::new(query).accept_parts();
        schema.execute_stream(request).collect().await
    }

    /// Without memory for more that waits, all of an object is there at once.
    #[tokio::test]
    async fn nothing_is_left_for_later_without_memory() {
        for (query, data) in [
            ("{ id ... @defer { waits } }", "{id: 0, waits: 0}"),
            (
                "{ ... @defer { next { id } } next { waits ... @defer { b: batched } } }",
                "{next: {id: 1, waits: 1, b: 1}}",
            ),
            (
                "{ ...F @defer ...F } fragment F on Item { id ...G @defer } \
                 fragment G on Item { id waits }",
                "{id: 0, waits: 0}",
            ),
            (
                "{ items(count: 2) @stream { id ... @defer { batched } } }",
                "{items: [{id: 0, batched: 0}, {id: 1, batched: 1}]}",
            ),
            (
                "{ items(count: 2) { batched ... @defer { waits next { ... @defer { id } } } } }",
                "{items: [{batched: 0, waits: 0, next: {id: 1}}, \
                 {batched: 1, waits: 1, next: {id: 2}}]}",
            ),
        ] {
            assert!(run(None, query).await.len() > 1, "{query}");
            let all = run(Some(0), query).await;
            let [only] = &*all else {
                panic!("{query}: {} responses", all.len())
            };
            assert_eq!(only.errors, [], "{query}");
            assert_eq!(only.data.to_string(), data, "{query}");
        }
        let all = run(Some(0), "{ id ... @defer { fails } }").await;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].data, Value::Null);
        assert_eq!(
            all[0].errors[0].path(),
            [PathSegment::Field("fails".into())]
        );
    }

    /// Objects that are left for later take memory, however many there are in a list of which
    /// nothing waits. Each has its fields once, in its text or later.
    #[test]
    fn a_long_list_leaves_no_more_for_later_than_there_is_memory_for() {
        const COUNT: usize = 10_000;
        for (query, is_together) in [
            (
                "{ items(count: 10000) { id ... @defer { next { id } } } }",
                false,
            ),
            (
                "{ items(count: 10000) { id items(count: 1) @stream { next { id } } } }",
                false,
            ),
            // Those with a batch resolver are resolved together, so it is all of them or none.
            (
                "{ items(count: 10000) { id batched ... @defer { next { id } } } }",
                true,
            ),
        ] {
            let all = run(Some(256 * 1024), query).now_or_never();
            let all = all.expect("nothing waits");
            let told = |delivery: &Delivery| delivery.pending.len();
            let told: usize = all.iter().filter_map(Response::delivery).map(told).sum();
            assert!(told < COUNT / 10, "{query}: {told}");
            assert_eq!(told == 0, is_together, "{query}");
            let later = "next: {id: ";
            let first = all[0].data.to_string().matches(later).count();
            assert_eq!(first + told, COUNT, "{query}");
        }
    }
}
