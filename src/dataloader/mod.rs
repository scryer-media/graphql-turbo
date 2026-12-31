// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Batch loading support, used to solve N+1 problem.
//!
//! # Examples
//!
//! The spawner and the timer here are those of the feature `tokio`. Without it, any
//! [`Spawn`] and any [`Timer`] do.
//!
#![cfg_attr(feature = "tokio", doc = "```rust")]
#![cfg_attr(not(feature = "tokio"), doc = "```rust,ignore")]
//! use graphql_turbo::*;
//! use graphql_turbo::dataloader::*;
//! use std::convert::Infallible;
//! use graphql_turbo::dataloader::Loader;
//! use graphql_turbo::runtime::{TokioSpawner, TokioTimer};
//!
//! /// This loader simply converts the integer key into a string value.
//! struct MyLoader;
//!
//! impl Loader<i32> for MyLoader {
//!     type Value = String;
//!     type Error = Infallible;
//!
//!     async fn load(&self, keys: &[i32]) -> Result<Vec<Option<String>>, Infallible> {
//!         // Use `MyLoader` to load data.
//!         Ok(keys.iter().map(|n| Some(n.to_string())).collect())
//!     }
//! }
//!
//! struct Query;
//!
//! #[Object]
//! impl Query {
//!     async fn value(&self, ctx: &Context<'_>, n: i32) -> Option<String> {
//!         ctx.data_unchecked::<DataLoader<MyLoader>>().load_one(n).await.unwrap()
//!     }
//! }
//!
//! # tokio::runtime::Runtime::new().unwrap().block_on(async move {
//! let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
//! let query = r#"
//!     {
//!         v1: value(n: 1)
//!         v2: value(n: 2)
//!         v3: value(n: 3)
//!         v4: value(n: 4)
//!         v5: value(n: 5)
//!     }
//! "#;
//! let request = Request::new(query).data(DataLoader::new(MyLoader, TokioSpawner::current(), TokioTimer::default()));
//! let res = schema.execute(request).await.into_result().unwrap().data;
//!
//! assert_eq!(res, value!({
//!     "v1": "1",
//!     "v2": "2",
//!     "v3": "3",
//!     "v4": "4",
//!     "v5": "5",
//! }));
//! # });
//! ```

mod cache;
mod error;
mod order;

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    future::{Future, poll_fn},
    hash::{BuildHasher, Hash},
    marker::PhantomData,
    pin::Pin,
    ptr,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker, ready},
    time::{Duration, Instant},
};

pub use cache::{CacheFactory, CacheStorage, HashMapCache, LruCache, NoCache};
pub use error::LoadError;
use futures_util::{
    future::BoxFuture,
    task::{FutureObj, Spawn},
};
pub use order::in_order;
use rustc_hash::FxBuildHasher;
#[cfg(feature = "tracing")]
use tracing::{Instrument, Span, info_span};

use crate::{
    after_poll::{self, Request},
    hash::{self, HashMap, HashState},
    runtime::Timer,
};

/// Runs the body of an `async fn` in a span. It is the body as it is without the
/// feature `tracing`.
#[cfg(feature = "tracing")]
macro_rules! in_span {
    ($name:literal, $body:block) => {
        async move $body.instrument(info_span!($name)).await
    };
}

#[cfg(not(feature = "tracing"))]
macro_rules! in_span {
    ($name:literal, $body:block) => {
        $body
    };
}

// Every key type of every loader gets its own copy of any code that is generic
// over it, and a large schema has hundreds. So the keys, the cache and the
// answers are kept without their types, and everything that decides what happens
// when works on those. What needs a type is only: hashing, comparing and keeping
// a key, calling `Loader::load`, and taking values out of the answer.

/// A task in the span that starts it, if there is one.
#[cfg(feature = "tracing")]
fn traced(task: BoxFuture<'static, ()>, span: Span) -> BoxFuture<'static, ()> {
    if span.is_disabled() && Span::current().is_disabled() {
        return task;
    }
    Box::pin(task.instrument(span).in_current_span())
}

/// The answer to one call of [`Loader::load`].
type LoadResult<V, E> = Result<Vec<Option<V>>, E>;

/// The keys of a load: a `Vec` of the key type.
type Keys = dyn Any + Send + Sync;

/// A [`LoadResult`].
type AnyResult = Box<dyn Any + Send>;

/// Holds a `Box` of the [`CacheStorage`] of the key type.
type AnyCache = Box<dyn Any + Send + Sync>;

/// The cache of a key type, with its types.
type Cache<K, T> = Box<dyn CacheStorage<Key = K, Value = <T as Loader<K>>::Value>>;

/// Locks a mutex, also after a panic in a thread that held it: every critical
/// section here leaves the data valid.
fn lock<V: ?Sized>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A key that is asked for.
trait Key {
    fn hash(&self, hasher: &HashState) -> u64;

    /// Whether it is the key at `at`.
    fn is(&self, keys: &Keys, at: usize) -> bool;

    fn push_to(&self, keys: &mut Keys);
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static> Key for K {
    fn hash(&self, hasher: &HashState) -> u64 {
        hasher.hash_one(self)
    }

    fn is(&self, keys: &Keys, at: usize) -> bool {
        let keys = keys.downcast_ref::<Vec<K>>();
        keys.and_then(|keys| keys.get(at)) == Some(self)
    }

    fn push_to(&self, keys: &mut Keys) {
        if let Some(keys) = keys.downcast_mut::<Vec<K>>() {
            keys.push(self.clone());
        }
    }
}

/// A loader, for one of its key types.
trait LoadKeys: Send + Sync {
    /// A list for keys, with none in it and room for some.
    fn no_keys(&self, room: usize) -> Box<Keys>;

    /// `None` if it is not known which value is whose.
    fn load<'a>(&'a self, keys: &'a Keys) -> BoxFuture<'a, Option<AnyResult>>;

    /// Puts the values of a result into the cache.
    fn remember(&self, cache: &mut AnyCache, keys: &Keys, result: &AnyResult);
}

struct Typed<K, T> {
    loader: Arc<T>,
    key: PhantomData<fn() -> K>,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> LoadKeys for Typed<K, T> {
    fn no_keys(&self, room: usize) -> Box<Keys> {
        Box::new(Vec::<K>::with_capacity(room))
    }

    fn load<'a>(&'a self, keys: &'a Keys) -> BoxFuture<'a, Option<AnyResult>> {
        let keys = keys.downcast_ref::<Vec<K>>().map_or(&[][..], Vec::as_slice);
        Box::pin(async move {
            let result = self.loader.load(keys).await;
            if let Ok(values) = &result
                && values.len() != keys.len()
            {
                wrong_length(std::any::type_name::<T>(), keys.len(), values.len());
                return None;
            }
            Some(Box::new(result) as AnyResult)
        })
    }

    fn remember(&self, cache: &mut AnyCache, keys: &Keys, result: &AnyResult) {
        if let Some(Ok(values)) = result.downcast_ref::<LoadResult<T::Value, T::Error>>()
            && let Some(keys) = keys.downcast_ref::<Vec<K>>()
            && let Some(cache) = cache.downcast_mut::<Cache<K, T>>()
        {
            for (key, value) in keys.iter().zip(values) {
                if let Some(value) = value {
                    cache.insert(Cow::Borrowed(key), Cow::Borrowed(value));
                }
            }
        }
    }
}

/// Says what is wrong with a loader, which its callers cannot see.
fn wrong_length(loader: &str, keys: usize, values: usize) {
    #[cfg(feature = "tracing")]
    tracing::error!(
        loader,
        keys,
        values,
        "a loader has to return one value for each key"
    );
    #[cfg(not(feature = "tracing"))]
    let _ = (loader, keys, values);
}

/// Where each key is in its list, by the hash of the key.
#[derive(Default)]
struct Index {
    last: hash::HashMap<u64, usize>,
    /// For a key that has the hash of an earlier one: where that one is.
    earlier: hash::HashMap<usize, usize>,
}

impl Index {
    /// Where the key is.
    fn find(&self, hash: u64, key: &dyn Key, keys: &Keys) -> Option<usize> {
        let mut at = self.last.get(&hash);
        while let Some(found) = at {
            if key.is(keys, *found) {
                return Some(*found);
            }
            at = self.earlier.get(found);
        }
        None
    }

    /// Notes the key that is now at the end of the list.
    fn add(&mut self, hash: u64, at: usize) {
        if let Some(earlier) = self.last.insert(hash, at) {
            self.earlier.insert(at, earlier);
        }
    }

    /// Forgets the keys, and keeps the memory for the next ones if it is little.
    fn clear(&mut self) {
        if self.last.capacity() > 1024 {
            *self = Self::default();
        } else {
            self.last.clear();
            self.earlier.clear();
        }
    }
}

/// The answer of one load, which everyone who waits for it takes their part of.
///
/// One answer for all rather than a message for each: a large response waits
/// for thousands of keys, and a value is only copied or moved when the one who
/// asked goes on with it.
#[derive(Default)]
struct Answer {
    /// What is loaded, once that has started.
    keys: OnceLock<Box<Keys>>,
    state: Mutex<AnswerState>,
}

#[derive(Default)]
struct AnswerState {
    result: Option<AnyResult>,
    /// How many times each key was asked for, less those who have its value: the
    /// last one gets the value itself, and each before that a copy.
    waiting: Vec<u32>,
    /// Those who wait. All that are in one request see the end in the same poll of it.
    waiters: Vec<Waiters>,
    /// Set once there is a result, or once there never will be.
    ended: bool,
}

/// The futures of one request that wait for an answer, or all that are in none.
struct Waiters {
    request: Option<Weak<Request>>,
    wakers: Vec<Waker>,
}

/// How a future waits.
#[derive(Clone, Copy)]
struct Seat {
    /// Where its waker is in [`Waiters::wakers`], [`u32::MAX`] at first.
    waker_at: u32,
    /// The poll of the request in which it was polled last, and how often in that.
    poll: u16,
    times: u16,
}

impl Seat {
    const NEW: Self = Self {
        waker_at: u32::MAX,
        poll: 0,
        times: 0,
    };

    /// The executor polls a future once in each poll of the request, and what joins
    /// futures a few times. One that is polled more often belongs to a resolver that
    /// blocks the thread until the future ends, so there is no next poll before that.
    const BLOCKS: u16 = 256;

    /// Whether the resolver blocks until this future ends.
    fn blocks(&mut self, poll: u16) -> bool {
        if self.poll != poll {
            (self.poll, self.times) = (poll, 0);
        }
        self.times = self.times.saturating_add(1);
        self.times > Self::BLOCKS
    }
}

impl Waiters {
    fn are_in(&self, request: *const Request) -> bool {
        self.request.as_ref().map_or(ptr::null(), Weak::as_ptr) == request
    }

    /// Makes sure `waker` is woken. Futures of one task mostly share a waker,
    /// which is kept once.
    fn add_waker(&mut self, waker: &Waker, at: &mut u32) {
        let known = |at: usize| self.wakers.get(at).is_some_and(|it| it.will_wake(waker));
        if known(place(*at)) {
            return;
        }
        let last = self.wakers.len().wrapping_sub(1);
        let kept = if known(last) {
            last
        } else {
            self.wakers.push(waker.clone());
            self.wakers.len() - 1
        };
        // Where it does not fit, the waker is searched for again.
        *at = u32::try_from(kept).unwrap_or(u32::MAX);
    }
}

impl Answer {
    /// The keys that are loaded.
    fn keys(&self) -> &Keys {
        self.keys.get().map_or(&(), |keys| &**keys)
    }

    /// Notes that a key was asked for again.
    fn repeat(&self, at: usize) {
        if let Some(waiting) = lock(&self.state).waiting.get_mut(at) {
            *waiting = waiting.saturating_add(1);
        }
    }

    /// Ends the wait, with a result or without one.
    fn end(self: &Arc<Self>, result: Option<AnyResult>) {
        let mut requests = Vec::new();
        let others: Vec<Waiters> = {
            let mut state = lock(&self.state);
            if state.ended {
                return;
            }
            state.ended = true;
            state.result = result;
            let others = state.waiters.extract_if(.., |waiters| {
                let request = waiters.request.as_ref().and_then(Weak::upgrade);
                let is_other = request.is_none();
                requests.extend(request);
                is_other
            });
            others.collect()
        };
        for request in requests {
            if request.end(self.clone()) {
                self.wake(Arc::as_ptr(&request));
            }
        }
        for waker in others.into_iter().flat_map(|it| it.wakers) {
            waker.wake();
        }
    }

    /// Wakes the futures of a request while it is polled: a resolver may block the thread
    /// until one of them ends. The others go on after that poll.
    #[cold]
    fn wake(&self, request: *const Request) {
        let wakers: Vec<Waker> = {
            let state = lock(&self.state);
            let waiters = state.waiters.iter().filter(|it| it.are_in(request));
            waiters.flat_map(|it| &it.wakers).cloned().collect()
        };
        for waker in wakers {
            waker.wake();
        }
    }

    /// Waits for the end. `seat` is that of the future, [`Seat::NEW`] at first.
    fn poll(&self, cx: &mut Context<'_>, seat: &mut Seat) -> Poll<MutexGuard<'_, AnswerState>> {
        after_poll::with_request(|request| {
            let mut state = lock(&self.state);
            let id = request.map_or(ptr::null(), Arc::as_ptr);
            let ended = state.ended;
            let Some(waiters) = state.waiters.iter_mut().find(|it| it.are_in(id)) else {
                if ended {
                    return Poll::Ready(state);
                }
                seat.waker_at = 0;
                state.waiters.push(Waiters {
                    request: request.map(Arc::downgrade),
                    wakers: vec![cx.waker().clone()],
                });
                return Poll::Pending;
            };
            if ended {
                // The request has not shown it to the others yet.
                if request.is_none_or(|request| seat.blocks(request.this_poll())) {
                    return Poll::Ready(state);
                }
                waiters.add_waker(cx.waker(), &mut seat.waker_at);
                drop(state);
                cx.waker().wake_by_ref();
            } else {
                waiters.add_waker(cx.waker(), &mut seat.waker_at);
            }
            Poll::Pending
        })
    }
}

impl after_poll::Ended for Answer {
    fn show(&self, to: *const Request) {
        let waiters = {
            let mut state = lock(&self.state);
            let at = state.waiters.iter().position(|it| it.are_in(to));
            at.map(|at| state.waiters.swap_remove(at))
        };
        for waker in waiters.into_iter().flat_map(|it| it.wakers) {
            after_poll::wake(waker);
        }
    }
}

impl AnswerState {
    /// The values, once it has ended.
    fn values<V: 'static, E: Clone + 'static>(&mut self) -> Result<Values<'_, V>, LoadError<E>> {
        let result = self.result.as_mut();
        match result.and_then(|it| it.downcast_mut::<LoadResult<V, E>>()) {
            Some(Ok(values)) => Ok(Values {
                values,
                waiting: &mut self.waiting,
            }),
            Some(Err(err)) => Err(LoadError::Loader(err.clone())),
            None => Err(LoadError::NotLoaded),
        }
    }
}

/// The place in a list that a `u32` stands for.
fn place(at: u32) -> usize {
    usize::try_from(at).unwrap_or(usize::MAX)
}

/// The values of an answer.
struct Values<'a, V> {
    values: &'a mut [Option<V>],
    waiting: &'a mut [u32],
}

impl<V: Clone> Values<'_, V> {
    /// Takes the value of the key at `at` out, or copies it if others need it too.
    fn take(&mut self, at: u32) -> Option<V> {
        let at = place(at);
        let value = self.values.get_mut(at)?;
        match self.waiting.get_mut(at) {
            Some(waiting @ 2..) => {
                *waiting -= 1;
                value.clone()
            }
            _ => value.take(),
        }
    }
}

/// A load that others may still join, see [Loader::SHARE_RUNNING].
struct Running {
    id: u64,
    started: Instant,
    index: Index,
    answer: Arc<Answer>,
}

/// The requests for the keys of one type.
struct Slot {
    loader: Box<dyn LoadKeys>,
    /// See [Loader::SHARE_RUNNING].
    share: Option<Duration>,
    state: Mutex<SlotState>,
}

struct SlotState {
    /// The keys of the next batch, and its answer once there are any.
    keys: Box<Keys>,
    index: Index,
    /// See [`AnswerState::waiting`]. As long as `keys`.
    waiting: Vec<u32>,
    /// Whether something will load the next batch. After a panic in a method of a key
    /// or a value there may be keys that nothing loads yet.
    scheduled: bool,
    hasher: HashState,
    answer: Option<Arc<Answer>>,
    running: Vec<Running>,
    next_id: u64,
    /// `None` for [`NoCache`].
    cache: Option<AnyCache>,
    disable_cache: bool,
}

/// Where the value of a key will be: the answer, and the place of the key in its
/// list.
type Place = (Arc<Answer>, u32);

impl Slot {
    fn new(
        loader: Box<dyn LoadKeys>,
        share: Option<Duration>,
        cache: Option<AnyCache>,
    ) -> Arc<Self> {
        Arc::new(Self {
            share,
            state: Mutex::new(SlotState {
                keys: loader.no_keys(0),
                index: Index::default(),
                waiting: Vec::new(),
                scheduled: false,
                hasher: Default::default(),
                answer: None,
                running: Vec::new(),
                next_id: 0,
                cache,
                disable_cache: false,
            }),
            loader,
        })
    }

    /// Takes the next batch, if there are keys for it, and lets others join it
    /// if they may.
    fn start(self: &Arc<Self>, state: &mut SlotState) -> Option<Loading> {
        let answer = state.take(&*self.loader)?;
        let id = if self.share.is_some() {
            Some(state.start_running(&answer))
        } else {
            state.index.clear();
            None
        };
        Some(Loading {
            slot: self.clone(),
            answer,
            id,
        })
    }
}

/// A place in a list of keys. One that does not fit has no value: there is no batch
/// of four billion keys.
fn in_list(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

impl SlotState {
    /// Adds a key to the next batch unless a load that is running has it, one
    /// that is no older than `share`. Of these only the first `running` are looked at.
    /// Returns where its value will be, and whether that is in the next batch.
    fn ask(
        &mut self,
        (hash, key): (u64, &dyn Key),
        share: Option<Duration>,
        running: usize,
    ) -> (Place, bool) {
        if let Some(max_age) = share {
            let running = self.running.iter().take(running).find_map(|running| {
                let young = running.started.elapsed() <= max_age;
                let at = running.index.find(hash, key, running.answer.keys())?;
                young.then_some((&running.answer, at))
            });
            if let Some((answer, at)) = running {
                answer.repeat(at);
                return ((answer.clone(), in_list(at)), false);
            }
        }
        let at = if let Some(at) = self.index.find(hash, key, &*self.keys) {
            if let Some(waiting) = self.waiting.get_mut(at) {
                *waiting = waiting.saturating_add(1);
            }
            at
        } else {
            // This clones the key. If that panics, nothing has changed.
            key.push_to(&mut *self.keys);
            let at = self.waiting.len();
            self.waiting.push(1);
            self.index.add(hash, at);
            at
        };
        let answer = self.answer.get_or_insert_default();
        ((answer.clone(), in_list(at)), true)
    }

    /// The answer of the next batch, with its keys, if there are any.
    fn take(&mut self, loader: &dyn LoadKeys) -> Option<Arc<Answer>> {
        self.scheduled = false;
        let answer = self.answer.take()?;
        // The next batch often is as large, and a short list grows many times.
        let room = self.waiting.len().min(64);
        let keys = std::mem::replace(&mut self.keys, loader.no_keys(room));
        let waiting = std::mem::replace(&mut self.waiting, Vec::with_capacity(room));
        let _ = answer.keys.set(keys);
        lock(&answer.state).waiting = waiting;
        Some(answer)
    }

    /// Notes a load that others may join from now on.
    fn start_running(&mut self, answer: &Arc<Answer>) -> u64 {
        self.next_id += 1;
        self.running.push(Running {
            id: self.next_id,
            started: Instant::now(),
            index: std::mem::take(&mut self.index),
            answer: answer.clone(),
        });
        self.next_id
    }

    /// Closes a load to others.
    fn stop_running(&mut self, id: u64) {
        self.running.retain(|running| running.id != id);
    }
}

/// Ends a load when it is dropped, also when that is because of a panic: nobody
/// may wait for an answer that never comes.
struct Loading {
    slot: Arc<Slot>,
    answer: Arc<Answer>,
    /// Which running load it is, if others may join it.
    id: Option<u64>,
}

impl Loading {
    /// Loads the batch and answers everyone waiting for it.
    async fn run(self, disable_cache: bool) {
        let result = self.slot.loader.load(self.answer.keys()).await;
        self.finish(disable_cache, result);
    }

    /// Hands the result to the cache and to everyone waiting for it.
    fn finish(mut self, disable_cache: bool, result: Option<AnyResult>) {
        {
            let mut state = lock(&self.slot.state);
            // Before there is an answer: values that were taken are gone.
            if let Some(id) = self.id.take() {
                state.stop_running(id);
            }
            if !state.disable_cache
                && !disable_cache
                && let Some(cache) = &mut state.cache
                && let Some(result) = &result
            {
                self.slot.loader.remember(cache, self.answer.keys(), result);
            }
        }
        self.answer.end(result);
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            lock(&self.slot.state).stop_running(id);
        }
        self.answer.end(None);
    }
}

/// The task that fetches a batch after a while. If it is dropped before that,
/// as when the runtime refuses it, it ends the batch: nobody else would fetch
/// it, and calls that come later would keep joining it.
///
/// It only ever takes its own batch. That may have been full before its time and be
/// loaded already, and then the keys that wait now are those of a newer batch, which
/// has a task of its own.
struct Scheduled {
    slot: Arc<Slot>,
    /// The answer of the batch. None once it was taken.
    answer: Option<Arc<Answer>>,
    disable_cache: bool,
}

impl Scheduled {
    /// Loads after `delay`, so the keys asked for in the meantime join the
    /// batch.
    ///
    /// It may be dropped at any point, which ends the batch for all who wait for it with
    /// [`LoadError::NotLoaded`]: during the delay by the drop of `self`, and after that
    /// by the drop of [`Loading`].
    async fn run(mut self, timer: Arc<dyn Timer>, delay: Duration) {
        timer.delay(delay).await;
        let loading = self.start();
        if let Some(loading) = loading {
            loading.run(self.disable_cache).await;
        }
    }

    /// Takes the batch, unless that has happened.
    fn start(&mut self) -> Option<Loading> {
        let answer = self.answer.take()?;
        let mut state = lock(&self.slot.state);
        let next = state.answer.as_ref();
        if !next.is_some_and(|next| Arc::ptr_eq(next, &answer)) {
            return None;
        }
        self.slot.start(&mut state)
    }
}

/// A batch that is loaded once the request it belongs to has been polled.
struct AfterPoll {
    scheduled: Scheduled,
    spawner: Arc<dyn Spawn + Send + Sync>,
}

impl after_poll::Act for AfterPoll {
    fn act(mut self: Box<Self>) {
        if let Some(loading) = self.scheduled.start() {
            let task: BoxFuture<'static, ()> = Box::pin(loading.run(self.scheduled.disable_cache));
            #[cfg(feature = "tracing")]
            let task = traced(task, info_span!("start_fetch"));
            let _ = self.spawner.spawn_obj(FutureObj::new(task));
        }
    }
}

impl Drop for Scheduled {
    fn drop(&mut self) {
        // Dropping what loads the batch ends it. The lock is released before that.
        drop(self.start());
    }
}

/// Trait for batch loading.
pub trait Loader<K: Send + Sync + Hash + Eq + Clone + 'static>: Send + Sync + 'static {
    /// type of value.
    type Value: Send + Sync + Clone + 'static;

    /// Type of error.
    type Error: Send + Clone + 'static;

    /// How long after a load started a call for the same keys may still wait
    /// for it instead of starting its own.
    ///
    /// Off by default: the answer can then be as old as the moment the load
    /// started, so a caller that wrote or checked something in between could
    /// miss it. Turn it on for data where that is fine and which many parts of
    /// one request ask for at slightly different moments.
    const SHARE_RUNNING: Option<Duration> = None;

    /// Loads the values of the `keys`: one for each of them, in their order, and
    /// `None` for a key that has no value. Each key is there once, in the order
    /// they were first asked for.
    ///
    /// [`in_order`] makes this of values that come with their keys, as from a
    /// database or in a map. The library does not search for a value, it takes the
    /// one at the place of the key: if there are more or fewer values than keys,
    /// all calls end with [`LoadError::NotLoaded`].
    ///
    /// The compiler copies an `async fn load` into each crate that loads with it. To
    /// compile it once, return the future of a `pub async fn` that is not in an
    /// `impl`.
    fn load(
        &self,
        keys: &[K],
    ) -> impl Future<Output = Result<Vec<Option<Self::Value>>, Self::Error>> + Send;
}

/// The requests of every key type that a loader has been asked for. Each stays
/// where it is, so finding one takes no lock.
#[derive(Default)]
struct Slots([Link; 8]);

#[derive(Default)]
struct Link(OnceLock<Box<Linked>>);

struct Linked {
    key_type: TypeId,
    slot: Arc<Slot>,
    next: Link,
}

impl Slots {
    /// The slot of a key type, made with `create` the first time.
    fn get(&self, key_type: TypeId, create: &dyn Fn() -> Arc<Slot>) -> &Arc<Slot> {
        let hash = FxBuildHasher.hash_one(key_type);
        // Of eight, the highest three bits say which. The hash has as many as a `usize`.
        let [first, ..] = &self.0;
        let mut link = self
            .0
            .get((hash >> (usize::BITS - 3)) as usize)
            .unwrap_or(first);
        loop {
            let linked = link.0.get_or_init(|| {
                Box::new(Linked {
                    key_type,
                    slot: create(),
                    next: Link::default(),
                })
            });
            if linked.key_type == key_type {
                return &linked.slot;
            }
            link = &linked.next;
        }
    }
}

/// When a loader loads, whatever it loads.
struct Schedule {
    slots: Slots,
    /// Whether what a request asks for is loaded once that has been polled.
    after_poll: bool,
    /// How long everything else waits for more keys.
    delay: Duration,
    max_batch_size: usize,
    disable_cache: AtomicBool,
    spawner: Arc<dyn Spawn + Send + Sync>,
    timer: Arc<dyn Timer>,
}

impl Schedule {
    fn new(spawner: Arc<dyn Spawn + Send + Sync>, timer: Arc<dyn Timer>) -> Self {
        Self {
            slots: Slots::default(),
            after_poll: true,
            delay: Duration::from_millis(1),
            max_batch_size: 1000,
            disable_cache: false.into(),
            spawner,
            timer,
        }
    }

    /// Loads the batch if it is full, or schedules that when it is new.
    fn start(&self, slot: &Arc<Slot>, mut state: MutexGuard<'_, SlotState>, disable_cache: bool) {
        if state.waiting.len() >= self.max_batch_size {
            let loading = slot.start(&mut state);
            drop(state);
            if let Some(loading) = loading {
                self.load_now(loading, disable_cache);
            }
        } else if !std::mem::replace(&mut state.scheduled, true) {
            let scheduled = Scheduled {
                slot: slot.clone(),
                answer: state.answer.clone(),
                disable_cache,
            };
            drop(state);
            if self.after_poll && after_poll::is_polling() {
                after_poll::add(Box::new(AfterPoll {
                    scheduled,
                    spawner: self.spawner.clone(),
                }));
                return;
            }
            let task: BoxFuture<'static, ()> =
                Box::pin(scheduled.run(self.timer.clone(), self.delay));
            #[cfg(feature = "tracing")]
            let task = traced(task, info_span!("start_fetch"));
            self.spawn(task);
        }
    }

    /// Loads a batch that is full.
    fn load_now(&self, loading: Loading, disable_cache: bool) {
        let task: BoxFuture<'static, ()> = Box::pin(loading.run(disable_cache));
        #[cfg(feature = "tracing")]
        let task = traced(task, info_span!("immediate_load"));
        self.spawn(task);
    }

    /// Hands a task to the runtime. If that refuses it, the task is dropped,
    /// which ends the load.
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        let _ = self.spawner.spawn_obj(FutureObj::new(task));
    }

    fn cache_is_disabled(&self) -> bool {
        self.disable_cache.load(Ordering::SeqCst)
    }

    /// Asks for one key, with its slot locked.
    fn ask(
        &self,
        slot: &Arc<Slot>,
        mut state: MutexGuard<'_, SlotState>,
        key: &dyn Key,
        disable_cache: bool,
    ) -> Place {
        let hash = key.hash(&state.hasher);
        let (place, added) = state.ask((hash, key), slot.share, usize::MAX);
        if added {
            self.start(slot, state, disable_cache);
        }
        place
    }

    /// Asks for several keys, with their slot locked. `all` is the list that has them.
    /// `cached` looks for one in the cache, keeps what it finds, and says whether it did.
    ///
    /// A batch that is full is loaded, and the keys after that are in the next one.
    fn ask_all(
        &self,
        slot: &Arc<Slot>,
        state: MutexGuard<'_, SlotState>,
        (keys, all): (&mut dyn ExactSizeIterator<Item = &dyn Key>, &Keys),
        disable_cache: bool,
        cached: &mut dyn FnMut(&mut SlotState, usize) -> bool,
    ) -> Asked {
        let mut asked = Asked {
            answers: Vec::new(),
            within: Vec::with_capacity(keys.len()),
            order: Vec::new(),
            seat: Seat::NEW,
        };
        let mut full = Vec::new();
        // After `full`, so that it is unlocked before one of these is dropped.
        let mut state = state;
        let has_cache = state.cache.is_some();
        // Where each key is first in `all`, if they may not all be in one batch: one that is
        // there again is not loaded again.
        let fits = state.waiting.len().saturating_add(keys.len()) <= self.max_batch_size;
        let mut seen = (!fits).then(Index::default);
        // A key of a batch that is filled here is found in `seen`, or was in it before.
        let running = state.running.len().saturating_add(1);
        let mut any_added = false;
        for (at, key) in keys.enumerate() {
            if has_cache && cached(&mut state, at) {
                asked.within.push(CACHED);
                continue;
            }
            let hash = key.hash(&state.hasher);
            if let Some(seen) = &mut seen {
                match seen.find(hash, key, all) {
                    Some(first) if asked.repeat(first, &state) => continue,
                    Some(_) => {}
                    None => seen.add(hash, at),
                }
            }
            let (place, added) = state.ask((hash, key), slot.share, running);
            asked.wait_for(place);
            any_added |= added;
            if added && state.waiting.len() >= self.max_batch_size {
                full.extend(slot.start(&mut state));
                any_added = false;
            }
        }
        if any_added {
            self.start(slot, state, disable_cache);
        } else {
            drop(state);
        }
        for loading in full {
            self.load_now(loading, disable_cache);
        }
        asked.sort();
        asked
    }
}

/// Where the values of several keys will be.
struct Asked {
    /// Without those that have ended.
    answers: Vec<Arc<Answer>>,
    /// For each key, which of the answers it is, and where the key is in that.
    within: Vec<(u32, u32)>,
    /// The keys without those in the cache, in the order of their answers. Empty if there is
    /// one answer at most.
    order: Vec<u32>,
    /// For the last of the answers.
    seat: Seat,
}

/// In place of an answer for a key whose value was in the cache.
const CACHED: (u32, u32) = (u32::MAX, 0);

impl Asked {
    fn wait_for(&mut self, (answer, at): Place) {
        let known = |it: &Arc<_>| Arc::ptr_eq(it, &answer);
        let which = self.answers.iter().rposition(known).unwrap_or_else(|| {
            self.answers.push(answer);
            self.answers.len() - 1
        });
        self.within.push((in_list(which), at));
    }

    /// Waits once more for what the key at `first` waits for, unless that is in the next
    /// batch, which finds it itself.
    fn repeat(&mut self, first: usize, state: &SlotState) -> bool {
        let Some(&(which, at)) = self.within.get(first) else {
            return false;
        };
        let Some(answer) = self.answers.get(place(which)) else {
            return false;
        };
        let next = state.answer.as_ref();
        if next.is_some_and(|next| Arc::ptr_eq(next, answer)) {
            return false;
        }
        answer.repeat(place(at));
        self.within.push((which, at));
        true
    }

    /// Once all keys are there: each answer finds its own without a look at the others.
    fn sort(&mut self) {
        if self.answers.len() < 2 {
            return;
        }
        let keys = self.within.iter().enumerate();
        self.order = keys
            .filter(|(_, place)| **place != CACHED)
            .map(|(key, _)| in_list(key))
            .collect();
        let answer_of = |key: &u32| self.within.get(place(*key)).map(|(answer, _)| *answer);
        self.order.sort_by_key(answer_of);
    }

    /// Waits for the answers, the last one first, and gives each of them to `take`
    /// with the places of its keys.
    #[expect(clippy::type_complexity, reason = "the type is used in this one place")]
    fn poll<E>(
        &mut self,
        cx: &mut Context<'_>,
        take: &mut dyn FnMut(
            &mut AnswerState,
            &mut dyn Iterator<Item = (usize, u32)>,
        ) -> Result<(), E>,
    ) -> Poll<Result<(), E>> {
        while let Some(answer) = self.answers.last() {
            let mut state = ready!(answer.poll(cx, &mut self.seat));
            let which = in_list(self.answers.len() - 1);
            let within = &self.within;
            let answer_of = |key: usize| within.get(key).filter(|(answer, _)| *answer == which);
            let first = self
                .order
                .partition_point(|key| answer_of(place(*key)).is_none());
            let (mut every, mut own);
            let keys: &mut dyn Iterator<Item = usize> = if self.order.is_empty() {
                every = 0..within.len();
                &mut every
            } else {
                own = self.order.drain(first..).map(place);
                &mut own
            };
            let mut places = keys.filter_map(|key| Some((key, answer_of(key)?.1)));
            take(&mut state, &mut places)?;
            drop(state);
            self.answers.pop();
            self.seat = Seat::NEW;
        }
        Poll::Ready(Ok(()))
    }
}

/// The future of [`DataLoader::load_one`].
///
/// This is no `async fn`: each object of a list has one of these for each field that
/// loads, and that would keep the key next to what it waits for.
enum One<'a, K, T, C> {
    /// Nobody has polled it.
    New(&'a DataLoader<T, C>, K),
    Waits(Arc<Answer>, u32, Seat),
    Done,
}

/// The key is not pinned: it is moved out in the first poll.
impl<K, T, C> Unpin for One<'_, K, T, C> {}

impl<K, T, C> Future for One<'_, K, T, C>
where
    K: Send + Sync + Hash + Eq + Clone + 'static,
    T: Loader<K>,
    C: CacheFactory,
{
    type Output = Result<Option<T::Value>, LoadError<T::Error>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Self::New(loader, key) = &*self {
            match loader.submit_one(key) {
                Ok(cached) => {
                    *self = Self::Done;
                    return Poll::Ready(Ok(Some(cached)));
                }
                Err((answer, at)) => *self = Self::Waits(answer, at, Seat::NEW),
            }
        }
        let Self::Waits(answer, at, seat) = &mut *self else {
            // It has given its value.
            return Poll::Pending;
        };
        let value = {
            let mut state = ready!(answer.poll(cx, seat));
            state.values().map(|mut values| values.take(*at))
        };
        *self = Self::Done;
        Poll::Ready(value)
    }
}

/// Data loader.
///
/// Reference: <https://github.com/facebook/dataloader>
///
/// # When it loads
///
/// The executor calls the resolvers of all fields that are there before it waits.
/// So when it waits, the keys that these have asked for are together, and are loaded
/// at once: each level of a query is one batch, and no time passes for it.
///
/// A resolver that waits for something else before it asks the loader is in a later
/// batch: that of all resolvers that go on in the same poll of the request. To
/// collect such keys for a time, set a [`delay`](DataLoader::delay).
///
/// A resolver must not block its thread until the loader answers, as with a `block_on`
/// in it: the poll of the request then never ends, and nothing is loaded. With a
/// [`delay`](DataLoader::delay) and a runtime of several threads that is possible.
///
/// What is asked for outside of the resolvers of a schema, as in a task of its own,
/// waits a millisecond for more keys, or for the `delay`.
pub struct DataLoader<T, C = NoCache> {
    loader: Arc<T>,
    cache_factory: C,
    schedule: Schedule,
}

impl<T> DataLoader<T, NoCache> {
    /// Use `Loader` to create a [DataLoader] that does not cache records.
    pub fn new<S, TR>(loader: T, spawner: S, timer: TR) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        Self {
            loader: Arc::new(loader),
            cache_factory: NoCache,
            schedule: Schedule::new(Arc::new(spawner), Arc::new(timer)),
        }
    }
}

impl<T, C: CacheFactory> DataLoader<T, C> {
    /// Use `Loader` to create a [DataLoader] with a cache factory.
    pub fn with_cache<S, TR>(loader: T, spawner: S, timer: TR, cache_factory: C) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        Self {
            loader: Arc::new(loader),
            cache_factory,
            schedule: Schedule::new(Arc::new(spawner), Arc::new(timer)),
        }
    }

    /// Loads this long after the first key was asked for, also in a request.
    ///
    /// This puts keys into one batch that are asked for at different moments, as
    /// by resolvers that wait for something else before, or by several requests.
    /// Every load of every level of a query then takes as much longer.
    #[must_use]
    pub fn delay(mut self, delay: Duration) -> Self {
        self.schedule.after_poll = false;
        self.schedule.delay = delay;
        self
    }

    /// Waits for no time either where no schema asks, as in a task of its own: the
    /// timer is given a delay of zero.
    #[must_use]
    pub fn without_delay(mut self) -> Self {
        self.schedule.after_poll = true;
        self.schedule.delay = Duration::ZERO;
        self
    }

    /// Set how many keys are loaded at once at most. (default: 1,000)
    ///
    /// When so many keys wait, they are loaded without waiting for more.
    #[must_use]
    pub fn max_batch_size(mut self, max_batch_size: usize) -> Self {
        self.schedule.max_batch_size = max_batch_size;
        self
    }

    /// Get the loader.
    #[inline]
    pub fn loader(&self) -> &T {
        &self.loader
    }

    /// Enable/Disable cache of all loaders.
    pub fn enable_all_cache(&self, enable: bool) {
        self.schedule.disable_cache.store(!enable, Ordering::SeqCst);
    }

    /// Enable/Disable cache of specified loader.
    pub async fn enable_cache<K>(&self, enable: bool)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        lock(&self.slot::<K>().state).disable_cache = !enable;
    }

    /// The requests of one key type.
    fn slot<K>(&self) -> &Arc<Slot>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        self.schedule.slots.get(TypeId::of::<K>(), &|| {
            let cache = (TypeId::of::<C>() != TypeId::of::<NoCache>()).then(|| {
                let cache: Cache<K, T> = self.cache_factory.create::<K, T::Value>();
                Box::new(cache) as AnyCache
            });
            let loader = Typed::<K, T> {
                loader: self.loader.clone(),
                key: PhantomData,
            };
            Slot::new(Box::new(loader), T::SHARE_RUNNING, cache)
        })
    }

    /// Does something with the cache of a key type.
    fn with_cache_of<K>(&self, act: impl FnOnce(&mut Cache<K, T>))
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let mut state = lock(&self.slot::<K>().state);
        let cache = state.cache.as_mut();
        if let Some(cache) = cache.and_then(|cache| cache.downcast_mut()) {
            act(cache);
        }
    }

    /// Loads the value of a key, or `None` if it has none.
    ///
    /// The key is asked for in the first poll of the future. That is a few words
    /// large, without a box, and does not have to be pinned.
    pub fn load_one<K>(
        &self,
        key: K,
    ) -> impl Future<Output = Result<Option<T::Value>, LoadError<T::Error>>> + Send + Unpin
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        One::New(self, key)
    }

    /// Loads the values of several keys, without those that have none.
    ///
    /// All keys are asked for at once: that takes one lock, and one waker waits for
    /// their batch.
    pub async fn load_many<K, I>(
        &self,
        keys: I,
    ) -> Result<HashMap<K, T::Value>, LoadError<T::Error>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = K>,
        T: Loader<K>,
    {
        in_span!("load_many", {
            let submitted = self.submit(keys.into_iter().collect()).values().await?;
            Ok(submitted
                .keys
                .into_iter()
                .zip(submitted.found)
                .filter_map(|(key, value)| Some((key, value?)))
                .collect())
        })
    }

    /// Use this `DataLoader` to load one value for each key, in the order of
    /// the keys, and `None` for those that are `None` or have no value.
    ///
    /// This is what a `#[graphql(batch)]` resolver returns.
    pub async fn load_each<K, I>(
        &self,
        keys: I,
    ) -> Result<Vec<Option<T::Value>>, LoadError<T::Error>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = Option<K>>,
        T: Loader<K>,
    {
        in_span!("load_each", {
            let mut some = Vec::new();
            let asked: Vec<bool> = keys
                .into_iter()
                .map(|key| key.map(|key| some.push(key)).is_some())
                .collect();
            let mut values = self.submit(some).values().await?.found.into_iter();
            Ok(asked
                .into_iter()
                .map(|asked| if asked { values.next()? } else { None })
                .collect())
        })
    }

    /// The value of a key if the cache has it, or else what waits for it.
    fn submit_one<K>(&self, key: &K) -> Result<T::Value, Place>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let disable_cache = self.schedule.cache_is_disabled();
        let slot = self.slot::<K>();
        let mut state = lock(&slot.state);
        if let Some(value) = state.cached::<K, T>(key, disable_cache) {
            return Ok(value);
        }
        Err(self.schedule.ask(slot, state, key, disable_cache))
    }

    /// Adds keys to the current batch, and starts or schedules its fetch when
    /// that falls to this call.
    fn submit<K>(&self, keys: Vec<K>) -> Submitted<K, T>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let disable_cache = self.schedule.cache_is_disabled();
        let slot = self.slot::<K>();
        let mut found = Vec::new();
        found.resize_with(keys.len(), || None);
        let asked = self.schedule.ask_all(
            slot,
            lock(&slot.state),
            (&mut keys.iter().map(|key| key as &dyn Key), &keys),
            disable_cache,
            &mut |state, at| {
                let value = keys
                    .get(at)
                    .and_then(|key| state.cached::<K, T>(key, disable_cache));
                let is_there = value.is_some();
                if let Some(found) = found.get_mut(at) {
                    *found = value;
                }
                is_there
            },
        );
        Submitted { keys, found, asked }
    }

    /// Feed some data into the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    pub async fn feed_many<K, I>(&self, values: I)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = (K, T::Value)>,
        T: Loader<K>,
    {
        in_span!("feed_many", {
            self.with_cache_of::<K>(|cache| {
                for (key, value) in values {
                    cache.insert(Cow::Owned(key), Cow::Owned(value));
                }
            });
        })
    }

    /// Feed some data into the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    pub async fn feed_one<K>(&self, key: K, value: T::Value)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        in_span!("feed_one", {
            self.with_cache_of::<K>(|cache| cache.insert(Cow::Owned(key), Cow::Owned(value)));
        })
    }

    /// Clear a specific entry from the cache.
    ///
    /// **NOTE: if the cache type is [NoCache], this function will not take
    /// effect. **
    pub fn clear_one<K>(&self, key: &K)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        #[cfg(feature = "tracing")]
        let _in_span = info_span!("clear_one").entered();
        self.with_cache_of::<K>(|cache| cache.remove(key));
    }

    /// Clears the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    pub fn clear<K>(&self)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        #[cfg(feature = "tracing")]
        let _in_span = info_span!("clear").entered();
        self.with_cache_of::<K>(|cache| cache.clear());
    }

    /// Gets all values in the cache.
    pub async fn get_cached_values<K>(&self) -> HashMap<K, T::Value>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let mut values = HashMap::default();
        self.with_cache_of::<K>(|cache| {
            values.extend(cache.iter().map(|(k, v)| (k.clone(), v.clone())));
        });
        values
    }
}

impl SlotState {
    /// The value of a key, if the cache is on and has it.
    fn cached<K, T>(&mut self, key: &K, disable_cache: bool) -> Option<T::Value>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        if self.disable_cache || disable_cache {
            return None;
        }
        let cache = self.cache.as_mut()?;
        cache.downcast_mut::<Cache<K, T>>()?.get(key)
    }
}

/// What a call with many keys gets.
struct Submitted<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    keys: Vec<K>,
    /// The value of each key, as far as it is known.
    found: Vec<Option<T::Value>>,
    asked: Asked,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Submitted<K, T> {
    /// Waits for the batches, and finds the values of the other keys.
    async fn values(mut self) -> Result<Self, LoadError<T::Error>> {
        let Self { found, asked, .. } = &mut self;
        poll_fn(|cx| {
            asked.poll(cx, &mut |answer, places| {
                let mut values = answer.values()?;
                for (key, at) in places {
                    if let Some(found) = found.get_mut(key) {
                        *found = values.take(at);
                    }
                }
                Ok(())
            })
        })
        .await?;
        Ok(self)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // The keys are asked for outside of a request.
mod tests {
    use super::*;
    use crate::runtime::{TokioSpawner, TokioTimer};

    struct MyLoader;

    impl Loader<i32> for MyLoader {
        type Value = i32;
        type Error = ();

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, Self::Error> {
            assert!(keys.len() <= 10);
            Ok(keys.iter().copied().map(Some).collect())
        }
    }

    impl Loader<i64> for MyLoader {
        type Value = i64;
        type Error = ();

        async fn load(&self, keys: &[i64]) -> Result<Vec<Option<i64>>, Self::Error> {
            assert!(keys.len() <= 10);
            Ok(keys.iter().copied().map(Some).collect())
        }
    }

    #[tokio::test]
    async fn test_dataloader() {
        let loader = Arc::new(
            DataLoader::new(MyLoader, TokioSpawner::current(), TokioTimer::default())
                .max_batch_size(10),
        );
        assert_eq!(
            futures_util::future::try_join_all((0..100i32).map({
                let loader = loader.clone();
                move |n| {
                    let loader = loader.clone();
                    async move { loader.load_one(n).await }
                }
            }))
            .await
            .unwrap(),
            (0..100).map(Option::Some).collect::<Vec<_>>()
        );

        assert_eq!(
            futures_util::future::try_join_all((0..100i64).map({
                let loader = loader.clone();
                move |n| {
                    let loader = loader.clone();
                    async move { loader.load_one(n).await }
                }
            }))
            .await
            .unwrap(),
            (0..100).map(Option::Some).collect::<Vec<_>>()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_lists_share_a_loader() {
        let loader = Arc::new(DataLoader::new(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
        ));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..32 {
            let loader = loader.clone();
            tasks.spawn(async move {
                for _ in 0..10 {
                    let keys = (0..256i32).map(|i| i % 10);
                    let values = futures_util::future::try_join_all(
                        keys.clone().map(|key| loader.load_one(key)),
                    )
                    .await
                    .unwrap();
                    assert!(values.into_iter().eq(keys.map(Some)));
                }
            });
        }
        tokio::time::timeout(Duration::from_secs(5), tasks.join_all())
            .await
            .expect("concurrent lists stalled in DataLoader");
    }

    #[tokio::test]
    async fn test_duplicate_keys() {
        let loader = Arc::new(
            DataLoader::new(MyLoader, TokioSpawner::current(), TokioTimer::default())
                .max_batch_size(10),
        );
        assert_eq!(
            futures_util::future::try_join_all([1, 3, 5, 1, 7, 8, 3, 7].iter().copied().map({
                let loader = loader.clone();
                move |n| {
                    let loader = loader.clone();
                    async move { loader.load_one(n).await }
                }
            }))
            .await
            .unwrap(),
            [1, 3, 5, 1, 7, 8, 3, 7]
                .iter()
                .copied()
                .map(Option::Some)
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn test_dataloader_load_empty() {
        let loader = DataLoader::new(MyLoader, TokioSpawner::current(), TokioTimer::default());
        assert!(loader.load_many::<i32, _>(vec![]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_dataloader_with_cache() {
        let loader = DataLoader::with_cache(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
            HashMapCache::default(),
        );
        loader.feed_many(vec![(1, 10), (2, 20), (3, 30)]).await;

        // All from the cache
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 10), (2, 20), (3, 30)].into_iter().collect()
        );

        // Part from the cache
        assert_eq!(
            loader.load_many(vec![1, 5, 6]).await.unwrap(),
            vec![(1, 10), (5, 5), (6, 6)].into_iter().collect()
        );

        // All from the loader
        assert_eq!(
            loader.load_many(vec![8, 9, 10]).await.unwrap(),
            vec![(8, 8), (9, 9), (10, 10)].into_iter().collect()
        );

        // Clear cache
        loader.clear::<i32>();
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 1), (2, 2), (3, 3)].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn test_dataloader_with_cache_hashmap_fx() {
        let loader = DataLoader::with_cache(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
            HashMapCache::<FxBuildHasher>::new(),
        );
        loader.feed_many(vec![(1, 10), (2, 20), (3, 30)]).await;

        // All from the cache
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 10), (2, 20), (3, 30)].into_iter().collect()
        );

        // Part from the cache
        assert_eq!(
            loader.load_many(vec![1, 5, 6]).await.unwrap(),
            vec![(1, 10), (5, 5), (6, 6)].into_iter().collect()
        );

        // All from the loader
        assert_eq!(
            loader.load_many(vec![8, 9, 10]).await.unwrap(),
            vec![(8, 8), (9, 9), (10, 10)].into_iter().collect()
        );

        // Clear cache
        loader.clear::<i32>();
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 1), (2, 2), (3, 3)].into_iter().collect()
        );
    }

    /// Refuses or drops the first tasks it is given, and runs the others.
    struct Refusing {
        left: std::sync::atomic::AtomicUsize,
        accept: bool,
        spawner: TokioSpawner,
    }

    impl Spawn for Refusing {
        fn spawn_obj(
            &self,
            future: FutureObj<'static, ()>,
        ) -> Result<(), futures_util::task::SpawnError> {
            let refuse = |left: usize| left.checked_sub(1);
            if self
                .left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, refuse)
                .is_err()
            {
                return self.spawner.spawn_obj(future);
            }
            if self.accept {
                Ok(())
            } else {
                Err(futures_util::task::SpawnError::shutdown())
            }
        }
    }

    #[tokio::test]
    async fn test_a_task_that_does_not_run_ends_the_load() {
        // A full batch is loaded by a task of its own.
        for (accept, max_batch_size) in [(false, 1000), (true, 1000), (false, 1), (true, 1)] {
            // One for each load, or for each key.
            let tasks = if max_batch_size == 1 { 4 } else { 3 };
            let spawner = Refusing {
                left: tasks.into(),
                accept,
                spawner: TokioSpawner::current(),
            };
            let loader = DataLoader::new(MyLoader, spawner, TokioTimer::default())
                .max_batch_size(max_batch_size);
            let test = async {
                assert_eq!(loader.load_one(1).await, Err(LoadError::NotLoaded));
                assert_eq!(loader.load_many([1, 2]).await, Err(LoadError::NotLoaded));
                let each = loader.load_each([Some(1), None]).await;
                assert_eq!(each, Err(LoadError::NotLoaded));
                // The runtime works again.
                assert_eq!(loader.load_one(1).await, Ok(Some(1)));
            };
            tokio::time::timeout(Duration::from_secs(60), test)
                .await
                .expect("a load never ended");
        }
    }

    #[test]
    fn test_load_error() {
        let extended = {
            use crate::ErrorExtensions;
            crate::Error::new("no").extend_with(|_, e| e.set("code", "NO"))
        };
        assert_eq!(
            crate::Error::from(LoadError::Loader(extended.clone())),
            extended
        );
        assert_eq!(crate::Error::from(LoadError::Loader("no")).message, "no");
        let source = crate::Error::from(LoadError::Loader(std::fmt::Error));
        assert_eq!(source.source(), Some(&std::fmt::Error));
    }

    /// `?` lost the code unless the loader's error was an `Error`.
    #[test]
    fn a_load_that_did_not_end_has_a_code_whatever_the_error_of_the_loader_is() {
        fn load(err: LoadError<&'static str>) -> crate::Result<()> {
            Err(err)?
        }
        let of_text = load(LoadError::NotLoaded).unwrap_err();
        let of_error = crate::Error::from(LoadError::<crate::Error>::NotLoaded);
        for err in [of_text, of_error] {
            assert_eq!(err.code, Some(crate::ErrorCode::DataNotLoaded));
            assert_eq!(err.message, "The data was not loaded");
        }
    }

    #[tokio::test]
    async fn test_dataloader_with_lru_cache() {
        // The capacity is a limit: no room is reserved for it.
        for (cap, expected) in [(0, [1, 2]), (1, [1, 20]), (usize::MAX, [10, 20])] {
            let loader = DataLoader::with_cache(
                MyLoader,
                TokioSpawner::current(),
                TokioTimer::default(),
                LruCache::new(cap),
            );
            loader.feed_many([(1, 10), (2, 20)]).await;
            for (key, value) in [1, 2].into_iter().zip(expected).rev() {
                assert_eq!(loader.load_one(key).await.unwrap(), Some(value), "{cap}");
            }
        }
    }

    #[test]
    fn a_hash_map_cache_has_an_end_of_its_own() {
        let mut cache = HashMapCache::default().create::<i32, i32>();
        for key in 0..50_000 {
            cache.insert(Cow::Owned(key), Cow::Owned(key));
        }
        let kept = cache.iter().count();
        assert!((5_000..=10_000).contains(&kept), "{kept}");
    }

    #[test]
    fn a_hash_map_cache_forgets_what_nobody_asks_for() {
        for max in 0..7_usize {
            let mut cache = HashMapCache::default()
                .max_entries(max)
                .create::<i32, i32>();
            for key in 0..100 {
                cache.insert(Cow::Owned(key), Cow::Owned(-key));
                assert_eq!(cache.get(&key), (max > 0).then_some(-key));
                let kept = cache.iter().count();
                assert!(kept <= max, "{kept} of {max}");
                // Half of them are always there.
                let last = (0..=key).rev().take(max / 2);
                for key in last.collect::<Vec<_>>() {
                    assert!(cache.iter().any(|entry| entry == (&key, &-key)));
                }
            }
        }

        let mut cache = HashMapCache::default().max_entries(4).create::<i32, i32>();
        for key in 0..50 {
            cache.insert(Cow::Owned(key), Cow::Owned(key));
            // One that is asked for stays.
            assert_eq!(cache.get(&0), Some(0));
        }
        // The new value of a key is the only one.
        for value in 0..10 {
            cache.insert(Cow::Owned(0), Cow::Owned(value));
            assert_eq!(cache.iter().filter(|(key, _)| **key == 0).count(), 1);
            assert_eq!(cache.get(&0), Some(value));
        }
        cache.remove(&0);
        assert_eq!(cache.get(&0), None);
        cache.clear();
        assert_eq!(cache.iter().count(), 0);
    }

    #[tokio::test]
    async fn test_dataloader_disable_all_cache() {
        let loader = DataLoader::with_cache(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
            HashMapCache::default(),
        );
        loader.feed_many(vec![(1, 10), (2, 20), (3, 30)]).await;

        // All from the loader
        loader.enable_all_cache(false);
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 1), (2, 2), (3, 3)].into_iter().collect()
        );

        // All from the cache
        loader.enable_all_cache(true);
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 10), (2, 20), (3, 30)].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn test_dataloader_evict_one_from_cache() {
        let loader = DataLoader::with_cache(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
            HashMapCache::default(),
        );
        loader.feed_many(vec![(1, 10), (2, 20), (3, 30)]).await;

        // All from the cache
        loader.enable_all_cache(true);
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 10), (2, 20), (3, 30)].into_iter().collect()
        );

        // Remove one from cache
        loader.clear_one(&1);
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 1), (2, 20), (3, 30)].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn test_dataloader_disable_cache() {
        let loader = DataLoader::with_cache(
            MyLoader,
            TokioSpawner::current(),
            TokioTimer::default(),
            HashMapCache::default(),
        );
        loader.feed_many(vec![(1, 10), (2, 20), (3, 30)]).await;

        // All from the loader
        loader.enable_cache::<i32>(false).await;
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 1), (2, 2), (3, 3)].into_iter().collect()
        );

        // All from the cache
        loader.enable_cache::<i32>(true).await;
        assert_eq!(
            loader.load_many(vec![1, 2, 3]).await.unwrap(),
            vec![(1, 10), (2, 20), (3, 30)].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn test_dataloader_dead_lock() {
        struct MyDelayLoader;

        impl Loader<i32> for MyDelayLoader {
            type Value = i32;
            type Error = ();

            async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, Self::Error> {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(keys.iter().copied().map(Some).collect())
            }
        }

        let loader = Arc::new(
            DataLoader::with_cache(
                MyDelayLoader,
                TokioSpawner::current(),
                TokioTimer::default(),
                NoCache,
            )
            .delay(Duration::from_secs(1)),
        );
        let handle = tokio::spawn({
            let loader = loader.clone();
            async move {
                loader.load_many(vec![1, 2, 3]).await.unwrap();
            }
        });

        tokio::time::sleep(Duration::from_millis(500)).await;
        handle.abort();
        loader.load_many(vec![4, 5, 6]).await.unwrap();
    }

    /// Counts its loads, each of which takes 100 ms, and fails or panics on
    /// request.
    struct SlowLoader<const SHARED: bool>(Arc<Mutex<Vec<Vec<i32>>>>);

    impl<const SHARED: bool> Loader<i32> for SlowLoader<SHARED> {
        type Value = i32;
        type Error = String;

        const SHARE_RUNNING: Option<Duration> = if SHARED {
            Some(Duration::from_millis(60))
        } else {
            None
        };

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, Self::Error> {
            let mut sorted = keys.to_vec();
            sorted.sort_unstable();
            lock(&self.0).push(sorted);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!keys.contains(&-1), "asked to panic");
            if keys.contains(&0) {
                return Err("zero".to_string());
            }
            Ok(keys.iter().map(|k| Some(k * 10)).collect())
        }
    }

    fn slow_loader<const SHARED: bool>()
    -> (DataLoader<SlowLoader<SHARED>>, Arc<Mutex<Vec<Vec<i32>>>>) {
        let loads = Arc::new(Mutex::new(Vec::new()));
        let loader = DataLoader::new(
            SlowLoader(loads.clone()),
            TokioSpawner::current(),
            TokioTimer::default(),
        );
        (loader, loads)
    }

    async fn after<F: Future>(ms: u64, then: F) -> F::Output {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        then.await
    }

    #[tokio::test]
    async fn test_shares_a_running_load() {
        let (loader, loads) = slow_loader::<true>();
        let (first, second, third) = tokio::join!(
            loader.load_many(vec![1, 2, 3]),
            after(30, loader.load_many(vec![2, 3, 4])),
            after(30, loader.load_one(1)),
        );
        assert_eq!(
            first.unwrap(),
            HashMap::from_iter([(1, 10), (2, 20), (3, 30)])
        );
        assert_eq!(
            second.unwrap(),
            HashMap::from_iter([(2, 20), (3, 30), (4, 40)])
        );
        assert_eq!(third.unwrap(), Some(10));
        // Only the key nobody was loading yet is asked for again.
        assert_eq!(*lock(&loads), vec![vec![1, 2, 3], vec![4]]);

        // The load is over: the next call reads anew.
        assert_eq!(loader.load_one(1).await.unwrap(), Some(10));
        assert_eq!(lock(&loads).len(), 3);
    }

    #[tokio::test]
    async fn test_does_not_share_an_old_load() {
        let (loader, loads) = slow_loader::<true>();
        let (first, second) = tokio::join!(loader.load_one(1), after(80, loader.load_one(1)));
        assert_eq!((first.unwrap(), second.unwrap()), (Some(10), Some(10)));
        assert_eq!(lock(&loads).len(), 2);
    }

    #[tokio::test]
    async fn test_shares_nothing_by_default() {
        let (loader, loads) = slow_loader::<false>();
        let (first, second) = tokio::join!(loader.load_one(1), after(30, loader.load_one(1)));
        assert_eq!((first.unwrap(), second.unwrap()), (Some(10), Some(10)));
        assert_eq!(lock(&loads).len(), 2);
    }

    #[tokio::test]
    async fn test_shares_an_error() {
        let (loader, loads) = slow_loader::<true>();
        let (first, second) =
            tokio::join!(loader.load_one(0), after(30, loader.load_many(vec![0, 5])));
        assert_eq!(first.unwrap_err(), LoadError::Loader("zero".to_string()));
        assert_eq!(second.unwrap_err(), LoadError::Loader("zero".to_string()));
        assert_eq!(*lock(&loads), vec![vec![0], vec![5]]);
    }

    #[tokio::test]
    async fn test_a_panic_ends_a_shared_load() {
        let (loader, loads) = slow_loader::<true>();
        let loader = Arc::new(loader);
        let first = tokio::spawn({
            let loader = loader.clone();
            async move { loader.load_one(-1).await }
        });
        let joined = tokio::spawn({
            let loader = loader.clone();
            async move { after(30, loader.load_one(-1)).await }
        });
        // Both end, neither waits forever.
        assert_eq!(first.await.unwrap(), Err(LoadError::NotLoaded));
        assert_eq!(joined.await.unwrap(), Err(LoadError::NotLoaded));
        assert_eq!(lock(&loads).len(), 1);
        assert!(lock(&loader.slot::<i32>().state).running.is_empty());
    }

    /// A value that counts its copies.
    struct Row(Arc<std::sync::atomic::AtomicUsize>);

    impl Clone for Row {
        fn clone(&self) -> Self {
            self.0.fetch_add(1, Ordering::Relaxed);
            Self(self.0.clone())
        }
    }

    #[derive(Default)]
    struct Rows(Arc<std::sync::atomic::AtomicUsize>);

    impl Loader<i32> for Rows {
        type Value = Row;
        type Error = ();

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<Row>>, ()> {
            Ok(keys.iter().map(|_| Some(Row(self.0.clone()))).collect())
        }
    }

    #[tokio::test]
    async fn test_a_value_is_only_copied_for_others() {
        let rows = Rows::default();
        let copies = rows.0.clone();
        let loader = DataLoader::new(rows, TokioSpawner::current(), TokioTimer::default());

        let (one, many) = futures_util::join!(loader.load_one(1), loader.load_many([2, 3]));
        assert!(one.unwrap().is_some());
        assert_eq!(many.unwrap().len(), 2);
        assert_eq!(copies.load(Ordering::Relaxed), 0);

        let (one, again, many) = futures_util::join!(
            loader.load_one(1),
            loader.load_one(1),
            loader.load_many([1, 2, 2])
        );
        assert!(one.unwrap().is_some() && again.unwrap().is_some());
        assert_eq!(many.unwrap().len(), 2);
        // The last of three who ask for the 1 and of two for the 2 gets the value.
        assert_eq!(copies.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn test_a_loader_of_many_key_types() {
        struct Echo;

        macro_rules! keys {
            ($($key:ty)*) => {$(
                impl Loader<$key> for Echo {
                    type Value = $key;
                    type Error = ();

                    async fn load(&self, keys: &[$key]) -> Result<Vec<Option<$key>>, ()> {
                        Ok(keys.iter().cloned().map(Some).collect())
                    }
                }
            )*};
        }
        keys!(u8 u16 u32 u64 u128 i8 i16 i32 i64 i128 char bool String usize isize [u8; 2] [u8; 3]);

        let loader = DataLoader::new(Echo, TokioSpawner::current(), TokioTimer::default());
        for _ in 0..2 {
            let (small, number, text) = futures_util::join!(
                loader.load_one(1_u8),
                loader.load_one(1_u64),
                loader.load_one("1".to_owned()),
            );
            assert_eq!(small, Ok(Some(1)));
            assert_eq!(number, Ok(Some(1)));
            assert_eq!(text, Ok(Some("1".to_owned())));
            macro_rules! all {
                ($($key:expr),*) => {$( assert_eq!(loader.load_one($key).await, Ok(Some($key))); )*};
            }
            all!(
                2_u16, 2_u32, 2_u128, 2_i8, 2_i16, 2_i32, 2_i64, 2_i128, 'c', true, 2_usize
            );
            all!(2_isize, [2_u8; 2], [2_u8; 3]);
        }
    }

    /// Every third key has no value.
    struct SomeLoader(Arc<std::sync::Mutex<Vec<usize>>>);

    impl Loader<i32> for SomeLoader {
        type Value = i32;
        type Error = &'static str;

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, &'static str> {
            self.0.lock().unwrap().push(keys.len());
            if keys.contains(&-1) {
                return Err("no such key");
            }
            Ok(keys
                .iter()
                .map(|key| (key % 3 != 0).then_some(key * 10))
                .collect())
        }
    }

    #[tokio::test]
    async fn test_load_each_keeps_the_order() {
        for cache in [false, true] {
            let loads = Arc::default();
            let some = SomeLoader(Arc::clone(&loads));
            let (spawner, timer) = (TokioSpawner::current(), TokioTimer::default());
            let loader = DataLoader::with_cache(some, spawner, timer, HashMapCache::default());
            loader.enable_all_cache(cache);
            let keys = [Some(5), None, Some(1), Some(3), Some(5), None, Some(2)];
            let values = vec![Some(50), None, Some(10), None, Some(50), None, Some(20)];
            assert_eq!(loader.load_each(keys).await, Ok(values.clone()));
            assert_eq!(*loads.lock().unwrap(), [4]);

            // The key without a value is asked for again, and new ones.
            assert_eq!(
                loader.load_each([Some(4), Some(3), Some(5)]).await,
                Ok(vec![Some(40), None, Some(50)])
            );
            let expected = if cache { [4, 2] } else { [4, 3] };
            assert_eq!(*loads.lock().unwrap(), expected);

            // Nothing to load.
            assert_eq!(loader.load_each([None, None]).await, Ok(vec![None, None]));
            assert_eq!(loader.load_each::<i32, _>([]).await, Ok(vec![]));
            assert_eq!(loads.lock().unwrap().len(), 2);

            assert_eq!(
                loader.load_each([Some(8), Some(-1)]).await,
                Err(LoadError::Loader("no such key"))
            );
        }
    }

    #[tokio::test]
    async fn test_load_each_shares_a_batch() {
        let loads = Arc::default();
        let some = SomeLoader(Arc::clone(&loads));
        let loader = DataLoader::new(some, TokioSpawner::current(), TokioTimer::default());
        let (each, one, many) = futures_util::join!(
            loader.load_each([Some(2), None, Some(1)]),
            loader.load_one(1),
            loader.load_many([2, 4])
        );
        assert_eq!(each, Ok(vec![Some(20), None, Some(10)]));
        assert_eq!(one, Ok(Some(10)));
        assert_eq!(many, Ok(HashMap::from_iter([(2, 20), (4, 40)])));
        assert_eq!(*loads.lock().unwrap(), [3]);
    }

    /// Has as many values as the first key says.
    struct Miscounts;

    impl Loader<i32> for Miscounts {
        type Value = i32;
        type Error = ();

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, ()> {
            let first = keys.first().copied().unwrap_or_default();
            Ok((0..first).map(|_| Some(first)).collect())
        }
    }

    /// No one gets the value of someone else.
    #[tokio::test]
    async fn test_values_without_a_place_are_not_used() {
        let (spawner, timer) = (TokioSpawner::current(), TokioTimer::default());
        let loader = DataLoader::with_cache(Miscounts, spawner, timer, HashMapCache::default());
        for wrong in [[1, 5], [3, 5], [0, 5]] {
            assert_eq!(loader.load_many(wrong).await, Err(LoadError::NotLoaded));
        }
        assert_eq!(loader.load_one(9).await, Err(LoadError::NotLoaded));
        assert!(loader.get_cached_values::<i32>().await.is_empty());
        let each = loader.load_each([Some(2), Some(5)]).await;
        assert_eq!(each, Ok(vec![Some(2); 2]));
    }

    /// Each object of a list has one of these for each field that loads.
    #[test]
    fn test_the_future_of_a_load_is_small() {
        fn size<F: Future + Unpin>(_: &F) -> usize {
            size_of::<F>()
        }

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _guard = runtime.enter();
        let (spawner, timer) = (TokioSpawner::current(), TokioTimer::default());
        let loader = DataLoader::with_cache(MyLoader, spawner, timer, HashMapCache::default());
        assert!(size(&loader.load_one(1_i32)) <= 24);
        assert!(size(&loader.load_one(1_i64)) <= 24);
    }

    struct Woken;

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {}
    }

    #[tokio::test]
    async fn test_one_waker_waits_for_many_keys() {
        let loader = DataLoader::new(MyLoader, TokioSpawner::current(), TokioTimer::default());
        let waker = Waker::from(Arc::new(Woken));
        let mut cx = Context::from_waker(&waker);
        let mut many = Box::pin(loader.load_many(0..10_i32));
        let mut one = loader.load_one(3_i32);
        for _ in 0..3 {
            assert!(many.as_mut().poll(&mut cx).is_pending());
            assert!(Pin::new(&mut one).poll(&mut cx).is_pending());
        }
        {
            let state = lock(&loader.slot::<i32>().state);
            let answer = state.answer.as_ref().unwrap();
            let state = lock(&answer.state);
            let wakers: Vec<usize> = state.waiters.iter().map(|it| it.wakers.len()).collect();
            assert_eq!(wakers, [1]);
        }
        assert_eq!(many.await.unwrap().len(), 10);
        assert_eq!(one.await, Ok(Some(3)));
    }

    /// A key whose hash says nothing.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct SameHash(i32);

    impl Hash for SameHash {
        fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
    }

    struct KeptOrder(Arc<Mutex<Vec<Vec<i32>>>>);

    impl Loader<SameHash> for KeptOrder {
        type Value = i32;
        type Error = ();

        async fn load(&self, keys: &[SameHash]) -> Result<Vec<Option<i32>>, ()> {
            lock(&self.0).push(keys.iter().map(|key| key.0).collect());
            Ok(keys.iter().map(|key| Some(key.0 * 10)).collect())
        }
    }

    #[tokio::test]
    async fn test_keys_are_loaded_once_and_in_order() {
        let loads = Arc::default();
        let loader = DataLoader::new(
            KeptOrder(Arc::clone(&loads)),
            TokioSpawner::current(),
            TokioTimer::default(),
        );
        let (first, second) = futures_util::join!(
            loader.load_each([3, 1, 3, 2].map(SameHash).map(Some)),
            loader.load_each([1, 5, 2, 4].map(SameHash).map(Some))
        );
        assert_eq!(first, Ok([30, 10, 30, 20].map(Some).to_vec()));
        assert_eq!(second, Ok([10, 50, 20, 40].map(Some).to_vec()));
        assert_eq!(*lock(&loads), [[3, 1, 2, 5, 4]]);
    }

    /// Waits from tasks of their own, some of which give up.
    #[tokio::test]
    async fn test_every_task_that_waits_is_woken() {
        let runs = Arc::default();
        let loader = Arc::new(DataLoader::new(
            SlowLoader::<false>(runs),
            TokioSpawner::current(),
            TokioTimer::default(),
        ));
        let tasks: Vec<_> = (1..50)
            .map(|key| {
                let loader = loader.clone();
                tokio::spawn(async move { loader.load_one(key / 2 + 1).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        for (key, task) in (1..50).zip(tasks) {
            if key % 5 == 0 {
                task.abort();
            } else {
                assert_eq!(task.await.unwrap(), Ok(Some((key / 2 + 1) * 10)));
            }
        }
    }
}
