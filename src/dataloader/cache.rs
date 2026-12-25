// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{BuildHasher, Hash},
    marker::PhantomData,
    num::NonZeroUsize,
};

use crate::hash::HashState;

/// Factory for creating cache storage.
pub trait CacheFactory: Send + Sync + 'static {
    /// Create a cache storage.
    fn create<K, V>(&self) -> Box<dyn CacheStorage<Key = K, Value = V>>
    where
        K: Send + Sync + Clone + Eq + Hash + 'static,
        V: Send + Sync + Clone + 'static;
}

/// Cache storage for [DataLoader](crate::dataloader::DataLoader).
pub trait CacheStorage: Send + Sync + 'static {
    /// The key type of the record.
    type Key: Send + Sync + Clone + Eq + Hash + 'static;

    /// The value type of the record.
    type Value: Send + Sync + Clone + 'static;

    /// Returns a reference to the value of the key in the cache or None if it
    /// is not present in the cache.
    fn get(&mut self, key: &Self::Key) -> Option<Self::Value>;

    /// Puts a key-value pair into the cache. If the key already exists in the
    /// cache, then it updates the key's value.
    fn insert(&mut self, key: Cow<'_, Self::Key>, val: Cow<'_, Self::Value>);

    /// Removes the value corresponding to the key from the cache.
    fn remove(&mut self, key: &Self::Key);

    /// Clears the cache, removing all key-value pairs.
    fn clear(&mut self);

    /// Returns an iterator over the key-value pairs in the cache.
    fn iter(&self) -> Box<dyn Iterator<Item = (&'_ Self::Key, &'_ Self::Value)> + '_>;
}

/// No cache.
pub struct NoCache;

impl CacheFactory for NoCache {
    fn create<K, V>(&self) -> Box<dyn CacheStorage<Key = K, Value = V>>
    where
        K: Send + Sync + Clone + Eq + Hash + 'static,
        V: Send + Sync + Clone + 'static,
    {
        Box::new(NoCacheImpl {
            _mark1: PhantomData,
            _mark2: PhantomData,
        })
    }
}

struct NoCacheImpl<K, V> {
    _mark1: PhantomData<K>,
    _mark2: PhantomData<V>,
}

impl<K, V> CacheStorage for NoCacheImpl<K, V>
where
    K: Send + Sync + Clone + Eq + Hash + 'static,
    V: Send + Sync + Clone + 'static,
{
    type Key = K;
    type Value = V;

    #[inline]
    fn get(&mut self, _key: &K) -> Option<V> {
        None
    }

    #[inline]
    fn insert(&mut self, _key: Cow<'_, Self::Key>, _val: Cow<'_, Self::Value>) {}

    #[inline]
    fn remove(&mut self, _key: &K) {}

    #[inline]
    fn clear(&mut self) {}

    fn iter(&self) -> Box<dyn Iterator<Item = (&'_ Self::Key, &'_ Self::Value)> + '_> {
        Box::new(std::iter::empty())
    }
}

/// How many entries a [`HashMapCache`] holds if nothing else is set.
const ENTRIES: usize = 10_000;

/// [std::collections::HashMap] cache.
///
/// It holds at most 10,000 entries of each key type, or as many as
/// [`max_entries`](Self::max_entries) says, whatever their size: with values of 10 KB
/// that is 100 MB in each loader. After that it forgets those that nobody
/// asked for in a while, though not exactly the oldest first, which
/// [`LruCache`] does. An entry has no memory beside that in the map.
pub struct HashMapCache<S = HashState> {
    max_entries: usize,
    _mark: PhantomData<S>,
}

impl<S: Send + Sync + BuildHasher + Default + 'static> HashMapCache<S> {
    /// Use specified `S: BuildHasher` to create a `HashMap` cache.
    pub fn new() -> Self {
        Self {
            max_entries: ENTRIES,
            _mark: PhantomData,
        }
    }

    /// How many entries it may hold of each key type. With zero it holds none, like
    /// [`NoCache`].
    ///
    /// ```
    /// use graphql_turbo::{
    ///     dataloader::{DataLoader, HashMapCache, Loader},
    ///     runtime::{TokioSpawner, TokioTimer},
    /// };
    ///
    /// struct Squares;
    ///
    /// impl Loader<u64> for Squares {
    ///     type Value = u64;
    ///     type Error = std::convert::Infallible;
    ///
    ///     async fn load(&self, keys: &[u64]) -> Result<Vec<Option<u64>>, Self::Error> {
    ///         Ok(keys.iter().map(|key| Some(key * key)).collect())
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
    /// let cache = HashMapCache::default().max_entries(1_000_000);
    /// let (spawner, timer) = (TokioSpawner::current(), TokioTimer::default());
    /// let loader = DataLoader::with_cache(Squares, spawner, timer, cache);
    /// assert_eq!(loader.load_one(3).await, Ok(Some(9)));
    /// # });
    /// ```
    #[must_use]
    pub fn max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }
}

impl Default for HashMapCache<HashState> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Send + Sync + BuildHasher + Default + 'static> CacheFactory for HashMapCache<S> {
    fn create<K, V>(&self) -> Box<dyn CacheStorage<Key = K, Value = V>>
    where
        K: Send + Sync + Clone + Eq + Hash + 'static,
        V: Send + Sync + Clone + 'static,
    {
        // Each of the two maps needs room for one.
        if self.max_entries < 2 {
            return LruCache::new(self.max_entries).create();
        }
        Box::new(HashMapCacheImpl::<K, V, S> {
            new: HashMap::default(),
            old: HashMap::default(),
            half: self.max_entries / 2,
        })
    }
}

/// Once `new` has half of the entries that there may be, it becomes `old`, and what
/// was in that is gone. An entry of `old` that someone asks for moves to `new`.
struct HashMapCacheImpl<K, V, S> {
    new: HashMap<K, V, S>,
    old: HashMap<K, V, S>,
    half: usize,
}

impl<K: Eq + Hash, V, S: BuildHasher + Default> HashMapCacheImpl<K, V, S> {
    fn put(&mut self, key: K, value: V) {
        if self.new.len() >= self.half && !self.new.contains_key(&key) {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.insert(key, value);
    }
}

impl<K, V, S> CacheStorage for HashMapCacheImpl<K, V, S>
where
    K: Send + Sync + Clone + Eq + Hash + 'static,
    V: Send + Sync + Clone + 'static,
    S: Send + Sync + BuildHasher + Default + 'static,
{
    type Key = K;
    type Value = V;

    #[inline]
    fn get(&mut self, key: &Self::Key) -> Option<Self::Value> {
        if let Some(value) = self.new.get(key) {
            return Some(value.clone());
        }
        if self.old.is_empty() {
            return None;
        }
        let (key, value) = self.old.remove_entry(key)?;
        self.put(key, value.clone());
        Some(value)
    }

    #[inline]
    fn insert(&mut self, key: Cow<'_, Self::Key>, val: Cow<'_, Self::Value>) {
        self.old.remove(&*key);
        self.put(key.into_owned(), val.into_owned());
    }

    #[inline]
    fn remove(&mut self, key: &Self::Key) {
        self.new.remove(key);
        self.old.remove(key);
    }

    #[inline]
    fn clear(&mut self) {
        // Without their memory.
        self.new = HashMap::default();
        self.old = HashMap::default();
    }

    fn iter(&self) -> Box<dyn Iterator<Item = (&'_ Self::Key, &'_ Self::Value)> + '_> {
        Box::new(self.new.iter().chain(&self.old))
    }
}

/// LRU cache.
pub struct LruCache {
    cap: usize,
}

impl LruCache {
    /// Creates a new LRU Cache that holds at most `cap` items.
    ///
    /// Its memory grows with the items it holds. With a `cap` of zero it holds
    /// none, like [`NoCache`].
    pub fn new(cap: usize) -> Self {
        Self { cap }
    }
}

impl CacheFactory for LruCache {
    fn create<K, V>(&self) -> Box<dyn CacheStorage<Key = K, Value = V>>
    where
        K: Send + Sync + Clone + Eq + Hash + 'static,
        V: Send + Sync + Clone + 'static,
    {
        match NonZeroUsize::new(self.cap) {
            Some(cap) => Box::new(LruCacheImpl(lru::LruCache::sparse(cap))),
            None => NoCache.create(),
        }
    }
}

struct LruCacheImpl<K, V>(lru::LruCache<K, V>);

impl<K, V> CacheStorage for LruCacheImpl<K, V>
where
    K: Send + Sync + Clone + Eq + Hash + 'static,
    V: Send + Sync + Clone + 'static,
{
    type Key = K;
    type Value = V;

    #[inline]
    fn get(&mut self, key: &Self::Key) -> Option<Self::Value> {
        self.0.get(key).cloned()
    }

    #[inline]
    fn insert(&mut self, key: Cow<'_, Self::Key>, val: Cow<'_, Self::Value>) {
        self.0.put(key.into_owned(), val.into_owned());
    }

    #[inline]
    fn remove(&mut self, key: &Self::Key) {
        self.0.pop(key);
    }

    #[inline]
    fn clear(&mut self) {
        self.0.clear();
    }

    fn iter(&self) -> Box<dyn Iterator<Item = (&'_ Self::Key, &'_ Self::Value)> + '_> {
        Box::new(self.0.iter())
    }
}
