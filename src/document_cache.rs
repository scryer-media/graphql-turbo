use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use lru::LruCache;

use crate::parser::types::ExecutableDocument;

/// The longest query text kept, in bytes, so a few huge ones cannot fill the
/// memory.
const MAX_QUERY_LEN: usize = 128 * 1024;

/// The documents of the last requests that passed validation, by the query text
/// they were parsed from.
///
/// Clients send the same few queries over and over, and parsing and checking a
/// large one takes longer than running it.
pub(crate) struct DocumentCache(Mutex<LruCache<String, Arc<ExecutableDocument>>>);

impl DocumentCache {
    /// Keeps up to `capacity` documents.
    pub(crate) fn new(capacity: NonZeroUsize) -> Self {
        Self(Mutex::new(LruCache::new(capacity)))
    }

    /// The document of a query that passed validation before.
    pub(crate) fn get(&self, query: &str) -> Option<Arc<ExecutableDocument>> {
        self.documents().get(query).cloned()
    }

    /// Remembers a document that passed validation.
    pub(crate) fn insert(&self, query: &str, document: ExecutableDocument) {
        if query.len() <= MAX_QUERY_LEN {
            self.documents().put(query.to_string(), Arc::new(document));
        }
    }

    fn documents(&self) -> MutexGuard<'_, LruCache<String, Arc<ExecutableDocument>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
