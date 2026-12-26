// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Borrow,
    hash::Hash,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use lru::LruCache;

use super::{DocumentCacheOptions, KnownDocument, Passed, lock};
use crate::hash::HashState;
#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::QueryHash;

#[cfg(test)]
mod tests;

/// About what one entry takes in its table.
const ENTRY_SIZE: usize = 128;

/// The documents of the last requests that passed validation, by the text or by
/// the hash that they came with.
///
/// Clients send the same few queries over and over, and parsing and checking a
/// large one takes longer than running it.
///
/// Both kinds share the limits. When all of it is too much, the kind that has
/// more than half gives up the one it used longest ago. So a flood of one kind
/// takes at most the half that the other kind does not use, and what is in the
/// other half stays.
pub(crate) struct DocumentCache {
    options: DocumentCacheOptions,
    tables: Mutex<Tables>,
}

#[derive(Default)]
struct Tables {
    texts: Table<Box<str>>,
    #[cfg(feature = "persisted-queries")]
    hashes: Table<QueryHash>,
}

struct Table<K: Hash + Eq> {
    entries: LruCache<K, Entry, HashState>,
    /// What the documents in it take. They count their own growth here.
    bytes: Arc<AtomicUsize>,
}

struct Entry {
    known: Arc<KnownDocument>,
    /// The length of its text.
    query_len: usize,
    /// When it is too old.
    until: Option<Instant>,
}

impl<K: Hash + Eq> Default for Table<K> {
    fn default() -> Self {
        Self {
            entries: LruCache::unbounded_with_hasher(HashState::default()),
            bytes: Arc::default(),
        }
    }
}

impl<K: Hash + Eq> Table<K> {
    fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// The document, and the length of its text.
    fn get<Q>(
        &mut self,
        key: &Q,
        now: impl FnOnce() -> Instant,
    ) -> Option<(Arc<KnownDocument>, usize)>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let entry = self.entries.get(key)?;
        if entry.until.is_some_and(|until| until <= now()) {
            if let Some(entry) = self.entries.pop(key) {
                entry.known.leave();
            }
            return None;
        }
        Some((entry.known.clone(), entry.query_len))
    }

    fn put(&mut self, key: K, entry: Entry) {
        entry.known.enter(&self.bytes);
        if let Some((_, before)) = self.entries.push(key, entry) {
            before.known.leave();
        }
    }

    /// Gives up the document used longest ago.
    fn shrink(&mut self) -> bool {
        let last = self.entries.pop_lru();
        if let Some((_, entry)) = &last {
            entry.known.leave();
        }
        last.is_some()
    }
}

impl Tables {
    /// Makes both kinds fit into the limits.
    fn fit(&mut self, options: &DocumentCacheOptions) {
        loop {
            let texts = (self.texts.entries.len(), self.texts.bytes());
            #[cfg(feature = "persisted-queries")]
            let hashes = (self.hashes.entries.len(), self.hashes.bytes());
            #[cfg(not(feature = "persisted-queries"))]
            let hashes = (0, 0);
            let mut shrank = false;
            for (texts, hashes, limit) in [
                (texts.0, hashes.0, options.entries),
                (texts.1, hashes.1, options.bytes),
            ] {
                if texts.saturating_add(hashes) <= limit || shrank {
                    continue;
                }
                if texts > limit / 2 {
                    shrank = self.texts.shrink();
                }
                #[cfg(feature = "persisted-queries")]
                if !shrank {
                    shrank = self.hashes.shrink();
                }
            }
            if !shrank {
                return;
            }
        }
    }
}

impl DocumentCache {
    /// Room for the documents is made as they come.
    pub(crate) fn new(options: DocumentCacheOptions) -> Self {
        Self {
            options,
            tables: Mutex::default(),
        }
    }

    /// The document of a query that passed validation before.
    pub(crate) fn get(&self, query: &str) -> Option<Arc<KnownDocument>> {
        self.get_at(query, Instant::now)
    }

    fn get_at(&self, query: &str, now: impl FnOnce() -> Instant) -> Option<Arc<KnownDocument>> {
        // This text was never kept, and does not have to be hashed.
        if !self.takes(query.len()) {
            return None;
        }
        let mut tables = lock(&self.tables);
        tables.fit(&self.options);
        tables.texts.get(query, now).map(|(known, _)| known)
    }

    /// Remembers a document that passed validation.
    pub(crate) fn insert(&self, query: String, document: Passed) -> Arc<KnownDocument> {
        self.insert_at(query, document, Instant::now)
    }

    fn insert_at(
        &self,
        query: String,
        document: Passed,
        now: impl FnOnce() -> Instant,
    ) -> Arc<KnownDocument> {
        let length = query.len();
        let (known, entry) = self.entry(length, length, document, now);
        if let Some(entry) = entry {
            let mut tables = lock(&self.tables);
            tables.texts.put(query.into_boxed_str(), entry);
            tables.fit(&self.options);
        }
        known
    }

    /// The document of a query that was registered under this hash, and the length of
    /// its text.
    #[cfg(feature = "persisted-queries")]
    pub(crate) fn get_hash(&self, hash: &QueryHash) -> Option<(Arc<KnownDocument>, usize)> {
        let mut tables = lock(&self.tables);
        tables.fit(&self.options);
        tables.hashes.get(hash, Instant::now)
    }

    /// Registers a document that passed validation, whose text has this length.
    /// Says whether it is kept.
    #[cfg(feature = "persisted-queries")]
    pub(crate) fn insert_hash(
        &self,
        hash: QueryHash,
        query_len: usize,
        document: Passed,
    ) -> (Arc<KnownDocument>, bool) {
        let (known, entry) = self.entry(query_len, 0, document, Instant::now);
        let kept = entry.is_some();
        if let Some(entry) = entry {
            let mut tables = lock(&self.tables);
            tables.hashes.put(hash, entry);
            tables.fit(&self.options);
        }
        (known, kept)
    }

    /// Whether the text of a query may be this long.
    pub(crate) fn takes(&self, query_len: usize) -> bool {
        query_len <= self.options.query_bytes
    }

    /// No entry for a document that is too large to keep. `key` is the size of
    /// what the key has beside the entry.
    fn entry(
        &self,
        query_len: usize,
        key: usize,
        document: Passed,
        now: impl FnOnce() -> Instant,
    ) -> (Arc<KnownDocument>, Option<Entry>) {
        if !self.takes(query_len) || self.options.entries == 0 {
            return (Arc::new(KnownDocument::new(document)), None);
        }
        let known = Arc::new(KnownDocument::measured(document, key + ENTRY_SIZE));
        let fits = known.base_size <= self.options.bytes / 8;
        let entry = fits.then(|| Entry {
            known: known.clone(),
            query_len,
            // A time that the clock does not reach is no limit.
            until: self
                .options
                .time_to_live
                .and_then(|time| now().checked_add(time)),
        });
        (known, entry)
    }
}
