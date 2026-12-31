// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Entities that a resolver finds many of at once.
//!
//! Each representation is resolved on its own, and is null with an error of its own if that
//! fails. Those that one resolver takes wait for the same call of it, which the first of
//! them makes.

use std::{
    future::poll_fn,
    sync::{Mutex, OnceLock, PoisonError, atomic::AtomicBool, atomic::Ordering},
    task::{Poll, Waker},
};

use super::{
    container::{OBJECT_GUARD, ObjectRef, ask_guards},
    input_guards::guard_each_entity,
    object::find_entity_params,
    output::{Call, Returned},
    rows::batch_values,
    value::resolve_inside,
};
use crate::{
    Any, Context, ErrorCode, Name, ServerError, ServerResult, Value,
    hash::IndexMap,
    parser::__private::plan::{Asked, Guards},
};

type Params = IndexMap<Name, Value>;

/// The representations that a resolver is to take at once, while its arguments are read.
#[doc(hidden)]
pub struct EntityBatch<'a> {
    left: std::vec::IntoIter<&'a Params>,
    /// Which of the values that the resolver returns each one gets.
    places: Vec<Result<usize, ServerError>>,
    accepted: usize,
}

impl<'a> EntityBatch<'a> {
    fn new(all: Vec<&'a Params>) -> Self {
        Self {
            places: Vec::with_capacity(all.len()),
            left: all.into_iter(),
            accepted: 0,
        }
    }

    /// The keys of the next one, which the resolver gets unless it is refused then.
    pub fn take_next(&mut self) -> Option<&'a Params> {
        let next = self.left.next()?;
        self.places.push(Ok(self.accepted));
        self.accepted += 1;
        Some(next)
    }

    /// The one that was taken last has an error, and the resolver does not get it.
    pub fn refuse(&mut self, error: ServerError) {
        if let Some(place @ Ok(_)) = self.places.last_mut() {
            *place = Err(error);
            self.accepted -= 1;
        }
    }

    /// Whether the resolver gets none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.accepted == 0
    }
}

/// What became of the call of a resolver.
struct Answer<'a> {
    places: Vec<Result<usize, ServerError>>,
    accepted: usize,
    returned: ServerResult<Returned<'a>>,
}

/// The representations that one resolver takes.
struct Batch<'a> {
    /// The number of the object that has it, and its own.
    key: (usize, u16),
    object: ObjectRef<'a>,
    /// The type of the entities.
    typename: &'a str,
    params: Vec<&'a Params>,
    /// Where the first of them is.
    first: usize,
    is_asked: AtomicBool,
    /// `None` if the call was dropped before it was done.
    answer: OnceLock<Option<Answer<'a>>>,
    waiting: Mutex<Vec<Waker>>,
}

/// Which representations are resolved together.
pub(crate) struct Batches<'a> {
    all: Vec<Batch<'a>>,
    /// The batch that each representation is in, and its number in there.
    of: Vec<Option<(usize, usize)>>,
}

impl<'a> Batches<'a> {
    /// Finds them. There are none in most schemas.
    pub(crate) fn find(
        root: ObjectRef<'a>,
        ctx: &'a Context<'a>,
        representations: &'a [Any],
    ) -> Self {
        let mut all: Vec<Batch<'a>> = Vec::new();
        let mut of = Vec::new();
        for (at, representation) in representations.iter().enumerate() {
            let Ok(Some((params, typename))) = find_entity_params(ctx, &representation.0) else {
                continue;
            };
            let Some((key, object)) = find_batch(root, ctx, typename, params) else {
                continue;
            };
            // There are as many as resolvers at most.
            let number = all.iter().position(|batch| batch.key == key);
            let number = number.unwrap_or_else(|| {
                all.push(Batch {
                    key,
                    object,
                    typename,
                    params: Vec::new(),
                    first: at,
                    is_asked: AtomicBool::new(false),
                    answer: OnceLock::new(),
                    waiting: Mutex::default(),
                });
                all.len() - 1
            });
            let Some(batch) = all.get_mut(number) else {
                continue;
            };
            of.resize(representations.len(), None);
            if let Some(of) = of.get_mut(at) {
                *of = Some((number, batch.params.len()));
            }
            batch.params.push(params);
        }
        Self { all, of }
    }

    /// The path that each call has, which is that of its first representation.
    pub(crate) fn contexts(&self, ctx: &'a Context<'a>) -> Vec<Context<'a>> {
        let contexts = self.all.iter().map(|batch| ctx.with_index(batch.first));
        contexts.collect()
    }

    /// How to find the representation at an index, if it is in one of these. `contexts` are
    /// from [`contexts`](Self::contexts).
    pub(crate) fn entity<'b>(
        &'b self,
        at: usize,
        contexts: &'a [Context<'a>],
    ) -> Option<InBatch<'b, 'a>> {
        let (number, place) = self.of.get(at).copied().flatten()?;
        Some(InBatch {
            batch: self.all.get(number)?,
            place,
            asks: contexts.get(number)?,
        })
    }
}

/// The resolver that takes a representation with others: the number of the object that has
/// it, and its own. `None` if there is none, or if one that comes first takes it alone.
fn find_batch<'a>(
    root: ObjectRef<'a>,
    ctx: &'a Context<'a>,
    typename: &str,
    params: &'a Params,
) -> Option<((usize, u16), ObjectRef<'a>)> {
    fn walk<'a>(
        object: ObjectRef<'a>,
        find: &dyn Fn(ObjectRef<'a>) -> Option<u16>,
        before: &mut Vec<ObjectRef<'a>>,
    ) -> Option<(u16, ObjectRef<'a>)> {
        if let Some(slot) = find(object) {
            return Some((slot, object));
        }
        before.push(object);
        (0..object.table().parts).find_map(|number| match object.part(number).into_object() {
            Ok(Some(part)) => walk(part, find, before),
            _ => None,
        })
    }

    let mut before = Vec::new();
    let find = |object: ObjectRef<'a>| object.entity_batch(typename, params);
    let (slot, object) = walk(root, &find, &mut before)?;
    // Such a call is dropped before it is polled, and with it what was read for it.
    let takes = |object: ObjectRef<'a>| {
        let mut takes = false;
        drop(Call::holding(ctx, || {
            let entity = object.find_entity(ctx, typename, params);
            takes = entity.is_some();
            entity.map_or_else(Call::none, |(call, _)| call)
        }));
        takes
    };
    let is_first = !before.iter().any(|object| takes(*object));
    is_first.then_some(((before.len(), slot), object))
}

/// One representation of a batch.
pub(crate) struct InBatch<'b, 'a> {
    batch: &'b Batch<'a>,
    place: usize,
    asks: &'a Context<'a>,
}

impl<'a> InBatch<'_, 'a> {
    /// Resolves it. `ctx` has its path.
    pub(crate) async fn resolve(self, ctx: &Context<'_>) -> ServerResult<Value> {
        let Some(answer) = self.batch.answer(self.asks).await else {
            return Err(internal(ctx, "The call of an entity resolver was dropped."));
        };
        let place = match answer.places.get(self.place) {
            Some(Ok(place)) => *place,
            Some(Err(error)) => return Err(error.clone()),
            None => return Err(internal(ctx, "A representation was not read.")),
        };
        let returned = match &answer.returned {
            Ok(returned) => returned,
            Err(error) => return Err(error.clone()),
        };
        let view = returned.as_view();
        let entity = batch_values(ctx, &view, answer.accepted)?.at(place);
        let inside = ctx.with_selection_set(&ctx.item.node.selection_set);
        resolve_inside!(apart: &entity, &inside, ctx.item, None)
    }
}

impl<'a> Batch<'a> {
    /// What the resolver returned. The first that asks for it makes the call, and the
    /// others wait until that is done or dropped.
    async fn answer(&self, ctx: &'a Context<'a>) -> Option<&Answer<'a>> {
        /// Tells the others however the call ends.
        struct Asks<'b, 'a>(&'b Batch<'a>);

        impl Drop for Asks<'_, '_> {
            fn drop(&mut self) {
                // Not if there is an answer.
                let _ = self.0.answer.set(None);
                let waiting = std::mem::take(&mut *self.0.waiting());
                waiting.into_iter().for_each(Waker::wake);
            }
        }

        if !self.is_asked.swap(true, Ordering::Relaxed) {
            let asks = Asks(self);
            let answer = self.ask(ctx).await;
            let _ = self.answer.set(Some(answer));
            drop(asks);
        }
        let mut place = None;
        poll_fn(|cx| {
            if self.answer.get().is_some() {
                return Poll::Ready(());
            }
            let mut waiting = self.waiting();
            // It may have come before the lock was taken, and is told of with it.
            if self.answer.get().is_some() {
                return Poll::Ready(());
            }
            match place.and_then(|place: usize| waiting.get_mut(place)) {
                Some(waker) => waker.clone_from(cx.waker()),
                None => {
                    place = Some(waiting.len());
                    waiting.push(cx.waker().clone());
                }
            }
            Poll::Pending
        })
        .await;
        self.answer.get()?.as_ref()
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<Waker>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the arguments for the representations of `batch`, and makes the call with those
    /// that can be read. The other is whether the guard of the object is asked before.
    fn call(&self, batch: &mut EntityBatch<'a>, ctx: &'a Context<'a>) -> (Call<'a>, bool) {
        let mut guarded = false;
        let call = Call::holding(ctx, || {
            let found = self.object.batch_entities(ctx, self.key.1, batch);
            found.map_or_else(Call::none, |(call, by_object)| {
                guarded = by_object;
                call
            })
        });
        (call, guarded)
    }

    /// Calls the resolver with all that it can read, but for what a guard refuses.
    async fn ask(&self, ctx: &'a Context<'a>) -> Answer<'a> {
        let mut batch = EntityBatch::new(self.params.clone());
        let (call, guarded) = self.call(&mut batch, ctx);
        let returned = self.called(&mut batch, call, guarded, ctx).await;
        Answer {
            places: batch.places,
            accepted: batch.accepted,
            // Each has it at its own path.
            returned: returned.map_err(|error| error.with_path(Vec::new())),
        }
    }

    /// Waits for the resolver, once the guard of its object has agreed, and those of the
    /// input fields that the representations have which it gets. A representation that has a
    /// field whose guard refuses is refused alone, as if it was the only one.
    async fn called(
        &self,
        batch: &mut EntityBatch<'a>,
        mut call: Call<'a>,
        guarded: bool,
        ctx: &'a Context<'a>,
    ) -> ServerResult<Returned<'a>> {
        if batch.is_empty() {
            return Ok(Returned::view(super::View::null()));
        }
        if guarded {
            let guard = self.object.table().object_guard;
            let guards = Guards::new(guard, Asked::No, Asked::No);
            ask_guards(self.object, OBJECT_GUARD, guards, false, None, ctx).await?;
        }
        let of_call = self.params.iter().zip(&batch.places).enumerate();
        let of_call =
            of_call.filter_map(|(at, (params, place))| place.is_ok().then_some((at, *params)));
        if let Some(asks) = guard_each_entity(ctx, self.typename, of_call) {
            let refused = asks.await;
            if !refused.is_empty() {
                // What was read for the others is in one list with what is refused.
                drop(call);
                call = self.call_without(refused, batch, ctx);
                if batch.is_empty() {
                    return Ok(Returned::view(super::View::null()));
                }
            }
        }
        call.wait(ctx).await
    }

    /// Makes the call again, for the representations that are left once these are refused.
    #[cold]
    fn call_without(
        &self,
        refused: Vec<(usize, ServerError)>,
        batch: &mut EntityBatch<'a>,
        ctx: &'a Context<'a>,
    ) -> Call<'a> {
        for (at, error) in refused {
            if let Some(place) = batch.places.get_mut(at) {
                *place = Err(error);
            }
        }
        let left = self.params.iter().zip(&batch.places);
        let left = left.filter_map(|(params, place)| place.is_ok().then_some(*params));
        let mut again = EntityBatch::new(left.collect());
        let (call, _) = self.call(&mut again, ctx);
        batch.accepted = again.accepted;
        let left = batch.places.iter_mut().filter(|place| place.is_ok());
        for (place, now) in left.zip(again.places) {
            *place = now;
        }
        call
    }
}

#[cold]
fn internal(ctx: &Context<'_>, message: &'static str) -> ServerError {
    ServerError::coded(ErrorCode::InternalServerError, message, Some(ctx.item.pos))
}

#[cfg(test)]
mod tests {
    use std::{
        future::pending,
        pin::pin,
        sync::{Arc, atomic::AtomicUsize, mpsc},
        task::Wake,
    };

    use super::*;
    use crate::{
        EmptyMutation, EmptySubscription, Object, Schema, SimpleObject,
        resolver_utils::container::RustObject, value,
    };

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct Item {
        id: i32,
    }

    /// Tells that it is dropped.
    struct Tells(mpsc::Sender<&'static str>);

    impl Drop for Tells {
        fn drop(&mut self) {
            let _ = self.0.send("dropped");
        }
    }

    /// Counts how often it wakes something.
    #[derive(Default)]
    struct Woken(AtomicUsize);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Woken {
        fn count(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    struct Query(mpsc::Sender<&'static str>);

    #[Object(internal)]
    impl Query {
        /// Never returns.
        #[graphql(entity, batch)]
        async fn items(&self, id: Vec<i32>) -> Vec<Item> {
            let _tells = Tells(self.0.clone());
            let _ = self.0.send("called");
            pending::<()>().await;
            id.into_iter().map(|id| Item { id }).collect()
        }

        /// Whether the call of `items` can be dropped by the one that makes it.
        async fn drops(&self, ctx: &Context<'_>) -> bool {
            drops(ObjectRef::Rust(RustObject::Dyn(self)), ctx);
            true
        }
    }

    fn drops(root: ObjectRef<'_>, ctx: &Context<'_>) {
        let item = |id: i32| Any(value!({ "__typename": "Item", "id": id }));
        let representations = [item(1), item(2), item(3)];
        #[allow(clippy::needless_late_init)] // It is dropped after the batches, which borrow it.
        let contexts;
        let batches = Batches::find(root, ctx, &representations);
        contexts = batches.contexts(ctx);
        let paths = [0, 1, 2].map(|at| ctx.with_index(at));
        let entity = |at: usize| {
            let entity = batches.entity(at, &contexts).unwrap();
            entity.resolve(&paths[at])
        };

        let wakers = [(); 3].map(|()| Arc::new(Woken::default()));
        let [calls, before, waits] = wakers.each_ref().map(|it| Waker::from(it.clone()));
        let mut calling = Box::pin(entity(0));
        let mut waiting = pin!(entity(1));
        let mut poll = std::task::Context::from_waker(&calls);
        assert!(calling.as_mut().poll(&mut poll).is_pending());
        // The last waker that it is polled with is the one that counts.
        for waker in [&before, &waits] {
            let mut poll = std::task::Context::from_waker(waker);
            assert!(waiting.as_mut().poll(&mut poll).is_pending());
        }
        assert_eq!(wakers.each_ref().map(|it| it.count()), [0, 0, 0]);

        drop(calling);
        assert_eq!(wakers.each_ref().map(|it| it.count()), [0, 0, 1]);
        // Neither the one that waited nor one that comes later calls it again.
        let later = pin!(entity(2));
        for entity in [waiting, later] {
            let mut poll = std::task::Context::from_waker(&waits);
            let Poll::Ready(Err(error)) = entity.poll(&mut poll) else {
                panic!("It waits for a call that is gone.");
            };
            let message = "The call of an entity resolver was dropped.";
            assert_eq!(error.message, message);
        }
    }

    #[tokio::test]
    async fn those_that_wait_end_if_the_call_is_dropped() {
        let (sender, receiver) = mpsc::channel();
        let schema = Schema::new(Query(sender), EmptyMutation, EmptySubscription).unwrap();
        let response = schema.execute("{ drops }").await;
        assert_eq!(response.errors, []);
        assert_eq!(response.data, value!({ "drops": true }));
        drop(schema);
        assert_eq!(receiver.iter().collect::<Vec<_>>(), ["called", "dropped"]);
    }
}
