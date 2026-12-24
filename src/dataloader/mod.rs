//! Batch loading support, used to solve N+1 problem.
//!
//! # Examples
//!
//! ```rust
//! use async_graphql::*;
//! use async_graphql::dataloader::*;
//! use std::collections::{HashSet, HashMap};
//! use std::convert::Infallible;
//! use async_graphql::dataloader::Loader;
//! use async_graphql::runtime::{TokioSpawner, TokioTimer};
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

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    collections::{HashMap, HashSet, hash_map::Entry},
    future::Future,
    hash::Hash,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub use cache::{CacheFactory, CacheStorage, HashMapCache, LruCache, NoCache};
use futures_channel::oneshot;
use futures_util::{
    future::BoxFuture,
    task::{FutureObj, Spawn},
};
use rustc_hash::FxBuildHasher;
#[cfg(feature = "tracing")]
use tracing::{Instrument, info_span, instrument};

use crate::runtime::Timer;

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

/// The answer to one `load_one` call.
type LoadOneResult<K, T> = Result<Option<<T as Loader<K>>::Value>, <T as Loader<K>>::Error>;

/// Someone waiting for a batch: the keys they asked it for, and where to send
/// the answer.
///
/// Most fields load one key, thousands of them in a large answer, so that has a
/// way of its own that needs no collections.
enum Waiter<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    One(K, oneshot::Sender<LoadOneResult<K, T>>),
    Many(Vec<K>, oneshot::Sender<LoadResult<K, T>>),
}

/// A load that others may still join, see [Loader::SHARE_RUNNING].
struct Running<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    id: u64,
    started: Instant,
    keys: HashSet<K>,
    joined: Vec<Waiter<K, T>>,
}

struct Requests<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    keys: HashSet<K>,
    pending: Vec<Waiter<K, T>>,
    running: Vec<Running<K, T>>,
    next_id: u64,
    cache_storage: Box<dyn CacheStorage<Key = K, Value = T::Value>>,
    disable_cache: bool,
}

type Batch<K, T> = (Vec<K>, Vec<Waiter<K, T>>);

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Requests<K, T> {
    fn new<C: CacheFactory>(cache_factory: &C) -> Self {
        Self {
            keys: Default::default(),
            pending: Vec::new(),
            running: Vec::new(),
            next_id: 0,
            cache_storage: cache_factory.create::<K, T::Value>(),
            disable_cache: false,
        }
    }

    fn take(&mut self) -> Batch<K, T> {
        (
            std::mem::take(&mut self.keys).into_iter().collect(),
            std::mem::take(&mut self.pending),
        )
    }

    /// Joins the loads already running for some of `keys`, and leaves only the
    /// others in it.
    fn join_running(
        &mut self,
        keys: &mut Vec<K>,
        max_age: Duration,
        pending: &mut Vec<oneshot::Receiver<LoadResult<K, T>>>,
    ) {
        for running in &mut self.running {
            if running.started.elapsed() > max_age {
                continue;
            }
            let (joined, rest) = std::mem::take(keys)
                .into_iter()
                .partition::<Vec<_>, _>(|key| running.keys.contains(key));
            *keys = rest;
            if !joined.is_empty() {
                let (tx, rx) = oneshot::channel();
                running.joined.push(Waiter::Many(joined, tx));
                pending.push(rx);
            }
        }
    }

    /// Joins a load already running for `key`, if there is one.
    fn join_running_one(
        &mut self,
        key: &K,
        max_age: Duration,
    ) -> Option<oneshot::Receiver<LoadOneResult<K, T>>> {
        let running = self
            .running
            .iter_mut()
            .find(|running| running.started.elapsed() <= max_age && running.keys.contains(key))?;
        let (tx, rx) = oneshot::channel();
        running.joined.push(Waiter::One(key.clone(), tx));
        Some(rx)
    }

    /// Notes a load that others may join from now on.
    fn start_running(&mut self, keys: &[K]) -> u64 {
        self.next_id += 1;
        self.running.push(Running {
            id: self.next_id,
            started: Instant::now(),
            keys: keys.iter().cloned().collect(),
            joined: Vec::new(),
        });
        self.next_id
    }

    /// Closes a load to others, and returns those who joined it.
    fn stop_running(&mut self, id: u64) -> Vec<Waiter<K, T>> {
        match self.running.iter().position(|running| running.id == id) {
            Some(at) => self.running.swap_remove(at).joined,
            None => Vec::new(),
        }
    }
}

/// Closes a load when it ends, also when it ends in a panic: nobody may wait
/// for an answer that never comes.
struct StopRunning<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    requests: Arc<Mutex<Requests<K, T>>>,
    id: u64,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Drop for StopRunning<K, T> {
    fn drop(&mut self) {
        let joined = lock(&self.requests).stop_running(self.id);
        drop(joined);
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

/// Hands the result of a batch to the cache and to everyone waiting for it.
fn answer<K, T>(
    requests: &Mutex<Requests<K, T>>,
    disable_cache: bool,
    waiters: Vec<Waiter<K, T>>,
    result: LoadResult<K, T>,
) where
    K: Send + Sync + Hash + Eq + Clone + 'static,
    T: Loader<K>,
{
    match result {
        Ok(values) => {
            {
                let mut requests = lock(requests);
                if !requests.disable_cache && !disable_cache {
                    for (key, value) in &values {
                        requests
                            .cache_storage
                            .insert(Cow::Borrowed(key), Cow::Borrowed(value));
                    }
                }
            }

            for waiter in waiters {
                match waiter {
                    Waiter::One(key, tx) => {
                        tx.send(Ok(values.get(&key).cloned())).ok();
                    }
                    Waiter::Many(keys, tx) => {
                        let mut res = HashMap::with_capacity(keys.len());
                        for key in keys {
                            if let Some(value) = values.get(&key) {
                                res.insert(key, value.clone());
                            }
                        }
                        tx.send(Ok(res)).ok();
                    }
                }
            }
        }
        Err(err) => {
            for waiter in waiters {
                match waiter {
                    Waiter::One(_, tx) => {
                        tx.send(Err(err.clone())).ok();
                    }
                    Waiter::Many(_, tx) => {
                        tx.send(Err(err.clone())).ok();
                    }
                }
            }
        }
    }
}

/// Loads one batch and answers everyone waiting for it.
fn load_batch<K, T>(
    inner: Arc<DataLoaderInner<T>>,
    requests: Arc<Mutex<Requests<K, T>>>,
    disable_cache: bool,
    (keys, mut waiters): Batch<K, T>,
) -> BoxFuture<'static, ()>
where
    K: Send + Sync + Hash + Eq + Clone + 'static,
    T: Loader<K>,
{
    let running = T::SHARE_RUNNING.map(|_| StopRunning {
        id: lock(&requests).start_running(&keys),
        requests: requests.clone(),
    });
    Box::pin(async move {
        let result = inner.loader.load(&keys).await;
        if let Some(running) = &running {
            waiters.extend(lock(&requests).stop_running(running.id));
        }
        answer(&requests, disable_cache, waiters, result);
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
    pub async fn load_one<K>(&self, key: K) -> Result<Option<T::Value>, T::Error>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        match self.submit_one(key) {
            Ok(cached) => Ok(Some(cached)),
            Err(pending) => pending.await.unwrap(),
        }
    }

    /// Use this `DataLoader` to load some data.
    #[cfg_attr(feature = "tracing", instrument(skip_all))]
    pub async fn load_many<K, I>(&self, keys: I) -> Result<HashMap<K, T::Value>, T::Error>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        I: IntoIterator<Item = K>,
        T: Loader<K>,
    {
        self.submit(keys.into_iter().collect()).values().await
    }

    /// The value of a key if the cache has it, or else what waits for it.
    fn submit_one<K>(&self, key: K) -> Result<T::Value, oneshot::Receiver<LoadOneResult<K, T>>>
    where
        K: Send + Sync + Hash + Eq + Clone + 'static,
        T: Loader<K>,
    {
        let disable_cache = self.disable_cache.load(Ordering::SeqCst);
        let requests = self.requests::<K>();
        let mut waiting = lock(&requests);
        if !waiting.disable_cache
            && !disable_cache
            && let Some(value) = waiting.cache_storage.get(&key)
        {
            return Ok(value);
        }
        if let Some(max_age) = T::SHARE_RUNNING
            && let Some(rx) = waiting.join_running_one(&key, max_age)
        {
            return Err(rx);
        }

        let first_of_batch = waiting.keys.is_empty();
        waiting.keys.insert(key.clone());
        let (tx, rx) = oneshot::channel();
        waiting.pending.push(Waiter::One(key, tx));
        self.start(&requests, waiting, first_of_batch, disable_cache);
        Err(rx)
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
            cached: HashMap::new(),
            pending: Vec::new(),
        };
        let mut missing = if waiting.disable_cache || disable_cache {
            keys
        } else {
            let mut missing = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(value) = waiting.cache_storage.get(&key) {
                    // Already in cache
                    submitted.cached.insert(key, value);
                } else {
                    missing.push(key);
                }
            }
            missing
        };
        if let Some(max_age) = T::SHARE_RUNNING {
            waiting.join_running(&mut missing, max_age, &mut submitted.pending);
        }
        if missing.is_empty() {
            return submitted;
        }

        let first_of_batch = waiting.keys.is_empty();
        waiting.keys.extend(missing.iter().cloned());
        let (tx, rx) = oneshot::channel();
        submitted.pending.push(rx);
        waiting.pending.push(Waiter::Many(missing, tx));
        self.start(&requests, waiting, first_of_batch, disable_cache);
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
            let batch = waiting.take();
            drop(waiting);
            let task = load_batch(self.inner.clone(), requests.clone(), disable_cache, batch);
            #[cfg(feature = "tracing")]
            let task: BoxFuture<'static, ()> = Box::pin(
                task.instrument(info_span!("immediate_load"))
                    .in_current_span(),
            );
            self.spawn(task);
        } else if first_of_batch {
            drop(waiting);
            let inner = self.inner.clone();
            let requests = requests.clone();
            let fetch = move || {
                let batch = lock(&requests).take();
                (!batch.0.is_empty()).then(|| load_batch(inner, requests, disable_cache, batch))
            };
            let task: BoxFuture<'static, ()> =
                Box::pin(fetch_after(self.timer.clone(), self.delay, Box::new(fetch)));
            #[cfg(feature = "tracing")]
            let task: BoxFuture<'static, ()> =
                Box::pin(task.instrument(info_span!("start_fetch")).in_current_span());
            self.spawn(task);
        }
    }

    /// Hands a task to the runtime.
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

/// What a call of `load_many` gets: the values the cache had, and the batches
/// its other keys are part of.
struct Submitted<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> {
    cached: HashMap<K, T::Value>,
    pending: Vec<oneshot::Receiver<LoadResult<K, T>>>,
}

impl<K: Send + Sync + Hash + Eq + Clone + 'static, T: Loader<K>> Submitted<K, T> {
    /// Waits for the batches, and returns every value there is.
    async fn values(self) -> LoadResult<K, T> {
        let mut values = self.cached;
        for rx in self.pending {
            let loaded = rx.await.unwrap()?;
            if values.is_empty() {
                values = loaded;
            } else {
                values.extend(loaded);
            }
        }
        Ok(values)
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
        assert_eq!(first.unwrap_err(), "zero");
        assert_eq!(second.unwrap_err(), "zero");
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
        assert!(first.await.is_err());
        assert!(joined.await.is_err());
        assert_eq!(lock(&loads).len(), 1);
        assert!(lock(&loader.requests::<i32>()).running.is_empty());
    }
}
