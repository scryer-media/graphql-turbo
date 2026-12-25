//! Batch loading support, used to solve N+1 problem.
//!
//! # Examples
//!
//! ```rust
//! use graphql_turbo::*;
//! use graphql_turbo::dataloader::*;
//! use std::collections::{HashSet, HashMap};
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
//!     async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, Self::Value>, Self::Error> {
//!         // Use `MyLoader` to load data.
//!         Ok(keys.iter().copied().map(|n| (n, n.to_string())).collect())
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
//! let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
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

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    collections::{HashMap, HashSet, hash_map::Entry},
    future::{Future, poll_fn},
    hash::Hash,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

pub use cache::{CacheFactory, CacheStorage, HashMapCache, LruCache, NoCache};
pub use error::LoadError;
use futures_util::{
    future::BoxFuture,
    task::{FutureObj, Spawn},
};
use rustc_hash::FxBuildHasher;
#[cfg(feature = "tracing")]
use tracing::{Instrument, info_span, instrument};

use crate::{hash::HashState, runtime::Timer};

/// The answer to one `load_many` call.
type LoadResult<K, T> = Result<HashMap<K, <T as Loader<K>>::Value>, <T as Loader<K>>::Error>;

/// One key type's `Mutex<Requests<K, T>>`, with its type erased.
type Slot = Arc<dyn Any + Send + Sync>;

/// The requests of every key type a loader has been asked for.
///
/// Every key type of every loader gets its own copy of any code that is generic
/// over it, and a large schema has hundreds. So whatever does not need the key
/// or value type lives in plain functions, and no generic code is `async` but
/// the call of [`Loader::load`] itself: a generic state machine is far larger
/// than the function it wraps.
#[derive(Default)]
struct Slots(Mutex<HashMap<TypeId, Slot, FxBuildHasher>>);

impl Slots {
    /// The slot of a key type, made with `create` the first time.
    fn get(&self, key_type: TypeId, create: &dyn Fn() -> Slot) -> Slot {
        match lock(&self.0).entry(key_type) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry.insert(create()).clone(),
        }
    }
}

/// Locks a mutex, also after a panic in a thread that held it: every critical
/// section here leaves the data valid.
fn lock<V: ?Sized>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `fetch` after `delay`, so the keys asked for in the meantime join the
/// batch.
async fn fetch_after(
    timer: Arc<dyn Timer>,
    delay: Duration,
    fetch: Box<dyn FnOnce() -> Option<BoxFuture<'static, ()>> + Send>,
) {
    timer.delay(delay).await;
    if let Some(batch) = fetch() {
        batch.await;
    }
}

/// A set of keys. They are hashed with a seed of its own, but quicker than the
/// standard library does it: each key a request asks for goes through here.
type KeySet<K> = HashSet<K, HashState>;

/// The answer of one load, which everyone who waits for it takes their part of.
///
/// One answer for all rather than a message for each: a large response waits
/// for thousands of keys, and a value is only copied or moved when the one who
/// asked goes on with it.
struct Answer<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>>(Mutex<AnswerState<K, T>>);

struct AnswerState<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    result: Option<LoadResult<K, T>>,
    /// Whether a key was asked for more than once, so that whoever takes its
    /// value has to leave it for the others.
    repeated: bool,
    waiting: Wakers,
}

/// Who to wake when an answer is there.
#[derive(Default)]
struct Wakers {
    wakers: Vec<Waker>,
    /// Set once there is an answer, or once there never will be.
    ended: bool,
}

impl Wakers {
    /// Makes sure `waker` is woken. Futures of one task mostly share a waker,
    /// which is kept once. `at` is where the last call for the same future put
    /// it.
    fn add(&mut self, waker: &Waker, at: &mut Option<usize>) {
        let known = |at: usize| self.wakers.get(at).is_some_and(|it| it.will_wake(waker));
        if at.is_some_and(known) {
            return;
        }
        let last = self.wakers.len().wrapping_sub(1);
        if known(last) {
            *at = Some(last);
        } else {
            *at = Some(self.wakers.len());
            self.wakers.push(waker.clone());
        }
    }

    fn end(&mut self) -> Vec<Waker> {
        self.ended = true;
        std::mem::take(&mut self.wakers)
    }
}

/// Wakes everyone who waits for an answer. Not generic, so every loader shares
/// it.
fn wake_all(wakers: Vec<Waker>) {
    for waker in wakers {
        waker.wake();
    }
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Answer<K, T> {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(AnswerState {
            result: None,
            repeated: false,
            waiting: Wakers::default(),
        })))
    }

    /// Notes that a key was asked for again.
    fn repeat(&self) {
        lock(&self.0).repeated = true;
    }

    /// Ends the wait, with an answer or without one.
    fn end(&self, result: Option<LoadResult<K, T>>) {
        let wakers = {
            let mut state = lock(&self.0);
            if state.waiting.ended {
                return;
            }
            state.result = result;
            state.waiting.end()
        };
        wake_all(wakers);
    }

    /// Gives `take` the values once they are there. It is told whether it has
    /// to leave them there.
    fn poll<R>(
        &self,
        cx: &Context<'_>,
        at: &mut Option<usize>,
        take: impl FnOnce(&mut HashMap<K, T::Value>, bool) -> R,
    ) -> Poll<Result<R, LoadError<T::Error>>> {
        let mut state = lock(&self.0);
        let AnswerState {
            result,
            repeated,
            waiting,
        } = &mut *state;
        match result {
            Some(Ok(values)) => Poll::Ready(Ok(take(values, *repeated))),
            Some(Err(err)) => Poll::Ready(Err(LoadError::Loader(err.clone()))),
            None if waiting.ended => Poll::Ready(Err(LoadError::NotLoaded)),
            None => {
                waiting.add(cx.waker(), at);
                Poll::Pending
            }
        }
    }
}

/// Takes the value of a key out, or copies it if others need it too.
fn take_value<K: Hash + Eq, V: Clone>(
    values: &mut HashMap<K, V>,
    key: &K,
    repeated: bool,
) -> Option<V> {
    if repeated {
        values.get(key).cloned()
    } else {
        values.remove(key)
    }
}

/// A load that others may still join, see [Loader::SHARE_RUNNING].
struct Running<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    id: u64,
    started: Instant,
    keys: KeySet<K>,
    answer: Arc<Answer<K, T>>,
}

struct Requests<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    /// The keys of the next batch, and its answer once there are any.
    keys: KeySet<K>,
    answer: Option<Arc<Answer<K, T>>>,
    running: Vec<Running<K, T>>,
    next_id: u64,
    cache_storage: Box<dyn CacheStorage<Key = K, Value = T::Value>>,
    disable_cache: bool,
}

type Batch<K, T> = (Vec<K>, Arc<Answer<K, T>>);

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Requests<K, T> {
    fn new<C: CacheFactory>(cache_factory: &C) -> Self {
        Self {
            keys: Default::default(),
            answer: None,
            running: Vec::new(),
            next_id: 0,
            cache_storage: cache_factory.create::<K, T::Value>(),
            disable_cache: false,
        }
    }

    /// Adds a key to the next batch, and returns its answer.
    fn add(&mut self, key: K) -> &Arc<Answer<K, T>> {
        let repeated = !self.keys.insert(key);
        let answer = self.answer.get_or_insert_with(Answer::new);
        if repeated {
            answer.repeat();
        }
        answer
    }

    /// The next batch, if there are keys for it.
    fn take(&mut self) -> Option<Batch<K, T>> {
        let answer = self.answer.take()?;
        Some((std::mem::take(&mut self.keys).into_iter().collect(), answer))
    }

    /// Joins a load already running for `key`, if there is one.
    fn join_running_one(&self, key: &K, max_age: Duration) -> Option<Arc<Answer<K, T>>> {
        let running = self
            .running
            .iter()
            .find(|running| running.started.elapsed() <= max_age && running.keys.contains(key))?;
        running.answer.repeat();
        Some(running.answer.clone())
    }

    /// Notes a load that others may join from now on.
    fn start_running(&mut self, keys: &[K], answer: Arc<Answer<K, T>>) -> u64 {
        self.next_id += 1;
        self.running.push(Running {
            id: self.next_id,
            started: Instant::now(),
            keys: keys.iter().cloned().collect(),
            answer,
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
struct Loading<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    requests: Arc<Mutex<Requests<K, T>>>,
    answer: Arc<Answer<K, T>>,
    /// Which running load it is, if others may join it.
    id: Option<u64>,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Loading<K, T> {
    /// Hands the result to the cache and to everyone waiting for it.
    fn finish(mut self, disable_cache: bool, result: LoadResult<K, T>) {
        {
            let mut requests = lock(&self.requests);
            // Before there is an answer: values that were taken are gone.
            if let Some(id) = self.id.take() {
                requests.stop_running(id);
            }
            if !requests.disable_cache
                && !disable_cache
                && let Ok(values) = &result
            {
                for (key, value) in values {
                    requests
                        .cache_storage
                        .insert(Cow::Borrowed(key), Cow::Borrowed(value));
                }
            }
        }
        self.answer.end(Some(result));
    }
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Drop for Loading<K, T> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            lock(&self.requests).stop_running(id);
        }
        self.answer.end(None);
    }
}

/// The task that fetches a batch after a while. If it is dropped before that,
/// as when the runtime refuses it, it ends the batch: nobody else would fetch
/// it, and calls that come later would keep joining it.
struct Scheduled<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    requests: Arc<Mutex<Requests<K, T>>>,
    /// The answer of the batch. None once the task has run.
    answer: Option<Arc<Answer<K, T>>>,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Scheduled<K, T> {
    /// The batch to fetch, if there still is one.
    fn run(mut self) -> Option<Batch<K, T>> {
        self.answer = None;
        lock(&self.requests).take()
    }
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Drop for Scheduled<K, T> {
    fn drop(&mut self) {
        let Some(answer) = self.answer.take() else {
            return;
        };
        // The keys are dropped after the lock is released.
        let _batch = {
            let mut requests = lock(&self.requests);
            match &requests.answer {
                Some(next) if Arc::ptr_eq(next, &answer) => requests.take(),
                // It was full before its time and is loaded already.
                _ => return,
            }
        };
        answer.end(None);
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

    /// Load the data set specified by the `keys`.
    fn load(
        &self,
        keys: &[K],
    ) -> impl Future<Output = Result<HashMap<K, Self::Value>, Self::Error>> + Send;
}

struct DataLoaderInner<T> {
    slots: Slots,
    loader: T,
}

/// Loads one batch and answers everyone waiting for it.
fn load_batch<K, T>(
    inner: Arc<DataLoaderInner<T>>,
    requests: Arc<Mutex<Requests<K, T>>>,
    disable_cache: bool,
    (keys, answer): Batch<K, T>,
) -> BoxFuture<'static, ()>
where
    K: Send + Sync + Hash + Eq + Clone + 'static,
    T: Loader<K>,
{
    let id = T::SHARE_RUNNING.map(|_| lock(&requests).start_running(&keys, answer.clone()));
    let loading = Loading {
        requests,
        answer,
        id,
    };
    Box::pin(async move {
        let result = inner.loader.load(&keys).await;
        loading.finish(disable_cache, result);
    })
}

/// Data loader.
///
/// Reference: <https://github.com/facebook/dataloader>
pub struct DataLoader<T, C = NoCache> {
    inner: Arc<DataLoaderInner<T>>,
    cache_factory: C,
    delay: Duration,
    max_batch_size: usize,
    disable_cache: AtomicBool,
    spawner: Box<dyn Spawn + Send + Sync>,
    timer: Arc<dyn Timer>,
}

impl<T> DataLoader<T, NoCache> {
    /// Use `Loader` to create a [DataLoader] that does not cache records.
    pub fn new<S, TR>(loader: T, spawner: S, timer: TR) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        Self {
            inner: Arc::new(DataLoaderInner {
                slots: Slots::default(),
                loader,
            }),
            cache_factory: NoCache,
            delay: Duration::from_millis(1),
            max_batch_size: 1000,
            disable_cache: false.into(),
            spawner: Box::new(spawner),
            timer: Arc::new(timer),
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
            inner: Arc::new(DataLoaderInner {
                slots: Slots::default(),
                loader,
            }),
            cache_factory,
            delay: Duration::from_millis(1),
            max_batch_size: 1000,
            disable_cache: false.into(),
            spawner: Box::new(spawner),
            timer: Arc::new(timer),
        }
    }

    /// Specify the delay time for loading data, the default is `1ms`.
    #[must_use]
    pub fn delay(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    /// pub fn Specify the max batch size for loading data, the default is
    /// `1000`.
    ///
    /// If the keys waiting to be loaded reach the threshold, they are loaded
    /// immediately.
    #[must_use]
    pub fn max_batch_size(self, max_batch_size: usize) -> Self {
        Self {
            max_batch_size,
            ..self
        }
    }

    /// Get the loader.
    #[inline]
    pub fn loader(&self) -> &T {
        &self.inner.loader
    }

    /// Enable/Disable cache of all loaders.
    pub fn enable_all_cache(&self, enable: bool) {
        self.disable_cache.store(!enable, Ordering::SeqCst);
    }

    /// Enable/Disable cache of specified loader.
    pub async fn enable_cache<K>(&self, enable: bool)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        lock(&self.requests::<K>()).disable_cache = !enable;
    }

    /// The requests of one key type.
    fn requests<K>(&self) -> Arc<Mutex<Requests<K, T>>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        self.inner
            .slots
            .get(TypeId::of::<K>(), &|| {
                Arc::new(Mutex::new(Requests::<K, T>::new(&self.cache_factory)))
            })
            .downcast::<Mutex<Requests<K, T>>>()
            .unwrap()
    }

    /// Use this `DataLoader` load a data.
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn load_one<K>(&self, key: K) -> Result<Option<T::Value>, LoadError<T::Error>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let answer = match self.submit_one(&key) {
            Ok(cached) => return Ok(Some(cached)),
            Err(answer) => answer,
        };
        let mut at = None;
        poll_fn(|cx| {
            answer.poll(cx, &mut at, |values, repeated| {
                take_value(values, &key, repeated)
            })
        })
        .await
    }

    /// Use this `DataLoader` to load some data.
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn load_many<K, I>(
        &self,
        keys: I,
    ) -> Result<HashMap<K, T::Value>, LoadError<T::Error>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = K>,
        T: Loader<K>,
    {
        let values = self.submit(keys.into_iter().collect()).values().await?;
        Ok(values
            .filter_map(|(key, value)| Some((key, value?)))
            .collect())
    }

    /// Use this `DataLoader` to load one value for each key, in the order of
    /// the keys, and `None` for those that are `None` or have no value.
    ///
    /// This is what a `#[graphql(batch)]` resolver returns.
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn load_each<K, I>(
        &self,
        keys: I,
    ) -> Result<Vec<Option<T::Value>>, LoadError<T::Error>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = Option<K>>,
        T: Loader<K>,
    {
        let mut some = Vec::new();
        let asked: Vec<bool> = keys
            .into_iter()
            .map(|key| key.map(|key| some.push(key)).is_some())
            .collect();
        let mut values = self.submit(some).values().await?;
        Ok(asked
            .into_iter()
            .map(|asked| if asked { values.next()?.1 } else { None })
            .collect())
    }

    /// The value of a key if the cache has it, or else what waits for it.
    fn submit_one<K>(&self, key: &K) -> Result<T::Value, Arc<Answer<K, T>>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let disable_cache = self.disable_cache.load(Ordering::SeqCst);
        let requests = self.requests::<K>();
        let mut waiting = lock(&requests);
        if !waiting.disable_cache
            && !disable_cache
            && let Some(value) = waiting.cache_storage.get(key)
        {
            return Ok(value);
        }
        if let Some(max_age) = T::SHARE_RUNNING
            && let Some(answer) = waiting.join_running_one(key, max_age)
        {
            return Err(answer);
        }

        let first_of_batch = waiting.keys.is_empty();
        let answer = waiting.add(key.clone()).clone();
        self.start(&requests, waiting, first_of_batch, disable_cache);
        Err(answer)
    }

    /// Adds keys to the current batch, and starts or schedules its fetch when
    /// that falls to this call.
    fn submit<K>(&self, keys: Vec<K>) -> Submitted<K, T>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let disable_cache = self.disable_cache.load(Ordering::SeqCst);
        let requests = self.requests::<K>();
        let mut waiting = lock(&requests);

        let mut submitted = Submitted {
            found: Vec::with_capacity(keys.len()),
            keys: Vec::new(),
            answers: Vec::new(),
        };
        let use_cache = !waiting.disable_cache && !disable_cache;
        let first_of_batch = waiting.keys.is_empty();
        let mut added = false;
        for key in &keys {
            if use_cache && let Some(value) = waiting.cache_storage.get(key) {
                submitted.found.push(Found::Value(Some(value)));
                continue;
            }
            if let Some(max_age) = T::SHARE_RUNNING
                && let Some(answer) = waiting.join_running_one(key, max_age)
            {
                submitted.wait_for(&answer);
                continue;
            }
            submitted.wait_for(waiting.add(key.clone()));
            added = true;
        }
        submitted.keys = keys;
        if added {
            self.start(&requests, waiting, first_of_batch, disable_cache);
        }
        submitted
    }

    /// Fetches the batch if it is full, or schedules that when it is new.
    fn start<K>(
        &self,
        requests: &Arc<Mutex<Requests<K, T>>>,
        mut waiting: MutexGuard<'_, Requests<K, T>>,
        first_of_batch: bool,
        disable_cache: bool,
    ) where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        if waiting.keys.len() >= self.max_batch_size {
            let Some(batch) = waiting.take() else {
                return;
            };
            drop(waiting);
            let task = load_batch(self.inner.clone(), requests.clone(), disable_cache, batch);
            #[cfg(feature = "tracing")]
            let task: BoxFuture<'static, ()> = Box::pin(
                task.instrument(info_span!("immediate_load"))
                    .in_current_span(),
            );
            self.spawn(task);
        } else if first_of_batch {
            let scheduled = Scheduled {
                requests: requests.clone(),
                answer: waiting.answer.clone(),
            };
            drop(waiting);
            let inner = self.inner.clone();
            let requests = requests.clone();
            let fetch = move || {
                let batch = scheduled.run();
                batch.map(|batch| load_batch(inner, requests, disable_cache, batch))
            };
            let task: BoxFuture<'static, ()> =
                Box::pin(fetch_after(self.timer.clone(), self.delay, Box::new(fetch)));
            #[cfg(feature = "tracing")]
            let task: BoxFuture<'static, ()> =
                Box::pin(task.instrument(info_span!("start_fetch")).in_current_span());
            self.spawn(task);
        }
    }

    /// Hands a task to the runtime. If that refuses it, the task is dropped,
    /// which ends the load.
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        let _ = self.spawner.spawn_obj(FutureObj::new(task));
    }

    /// Feed some data into the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn feed_many<K, I>(&self, values: I)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = (K, T::Value)>,
        T: Loader<K>,
    {
        let requests = self.requests::<K>();
        let mut requests = lock(&requests);
        for (key, value) in values {
            requests
                .cache_storage
                .insert(Cow::Owned(key), Cow::Owned(value));
        }
    }

    /// Feed some data into the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn feed_one<K>(&self, key: K, value: T::Value)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        self.feed_many(std::iter::once((key, value))).await;
    }

    /// Clear a specific entry from the cache.
    ///
    /// **NOTE: if the cache type is [NoCache], this function will not take
    /// effect. **
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub fn clear_one<K>(&self, key: &K)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let requests = self.requests::<K>();
        let mut requests = lock(&requests);
        requests.cache_storage.remove(key);
    }

    /// Clears the cache.
    ///
    /// **NOTE: If the cache type is [NoCache], this function will not take
    /// effect. **
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub fn clear<K>(&self)
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let requests = self.requests::<K>();
        let mut requests = lock(&requests);
        requests.cache_storage.clear();
    }

    /// Gets all values in the cache.
    pub async fn get_cached_values<K>(&self) -> HashMap<K, T::Value>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let requests = self.requests::<K>();
        lock(&requests)
            .cache_storage
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// What a call with many keys gets: where the value of each is.
struct Submitted<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    keys: Vec<K>,
    found: Vec<Found<T::Value>>,
    answers: Vec<Arc<Answer<K, T>>>,
}

/// Where the value of a key is.
enum Found<V> {
    Value(Option<V>),
    /// It will be in this one of the answers.
    In(usize),
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Submitted<K, T> {
    /// Finds out which of the answers a key will be in.
    fn wait_for(&mut self, answer: &Arc<Answer<K, T>>) {
        let known = |it: &Arc<_>| Arc::ptr_eq(it, answer);
        let at = self.answers.iter().rposition(known).unwrap_or_else(|| {
            self.answers.push(answer.clone());
            self.answers.len() - 1
        });
        self.found.push(Found::In(at));
    }

    /// Waits for the batches, and returns the value of each key.
    async fn values(
        mut self,
    ) -> Result<impl Iterator<Item = (K, Option<T::Value>)>, LoadError<T::Error>> {
        for (which, answer) in self.answers.iter().enumerate() {
            let (keys, found) = (&self.keys, &mut self.found);
            let mut at = None;
            poll_fn(|cx| {
                answer.poll(cx, &mut at, |values, repeated| {
                    for (key, found) in keys.iter().zip(&mut *found) {
                        if matches!(found, Found::In(at) if *at == which) {
                            *found = Found::Value(take_value(values, key, repeated));
                        }
                    }
                })
            })
            .await?;
        }
        Ok(self
            .keys
            .into_iter()
            .zip(self.found)
            .map(|(key, found)| match found {
                Found::Value(value) => (key, value),
                Found::In(_) => (key, None),
            }))
    }
}

#[cfg(test)]
mod tests {
    use rustc_hash::FxBuildHasher;

    use super::*;
    use crate::runtime::{TokioSpawner, TokioTimer};

    struct MyLoader;

    impl Loader<i32> for MyLoader {
        type Value = i32;
        type Error = ();

        async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, Self::Value>, Self::Error> {
            assert!(keys.len() <= 10);
            Ok(keys.iter().copied().map(|k| (k, k)).collect())
        }
    }

    impl Loader<i64> for MyLoader {
        type Value = i64;
        type Error = ();

        async fn load(&self, keys: &[i64]) -> Result<HashMap<i64, Self::Value>, Self::Error> {
            assert!(keys.len() <= 10);
            Ok(keys.iter().copied().map(|k| (k, k)).collect())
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
            let spawner = Refusing {
                left: 3.into(),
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
        for (err, message) in [
            (LoadError::Loader("no"), "no"),
            (LoadError::NotLoaded, "The data was not loaded"),
        ] {
            assert_eq!(crate::Error::from(err).message, message);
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

            async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, Self::Value>, Self::Error> {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(keys.iter().copied().map(|k| (k, k)).collect())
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

        async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, Self::Value>, Self::Error> {
            let mut sorted = keys.to_vec();
            sorted.sort_unstable();
            lock(&self.0).push(sorted);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!keys.contains(&-1), "asked to panic");
            if keys.contains(&0) {
                return Err("zero".to_string());
            }
            Ok(keys.iter().copied().map(|k| (k, k * 10)).collect())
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
        assert_eq!(first.unwrap(), HashMap::from([(1, 10), (2, 20), (3, 30)]));
        assert_eq!(second.unwrap(), HashMap::from([(2, 20), (3, 30), (4, 40)]));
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
        assert!(lock(&loader.requests::<i32>()).running.is_empty());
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

        async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, Row>, ()> {
            Ok(keys.iter().map(|key| (*key, Row(self.0.clone()))).collect())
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
    }

    /// Every third key has no value.
    struct SomeLoader(Arc<std::sync::Mutex<Vec<usize>>>);

    impl Loader<i32> for SomeLoader {
        type Value = i32;
        type Error = &'static str;

        async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, i32>, &'static str> {
            self.0.lock().unwrap().push(keys.len());
            if keys.contains(&-1) {
                return Err("no such key");
            }
            Ok(keys
                .iter()
                .filter(|key| *key % 3 != 0)
                .map(|key| (*key, key * 10))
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
