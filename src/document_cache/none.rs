use std::sync::Arc;

use super::{DocumentCacheOptions, KnownDocument, Passed};
#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::QueryHash;

/// What a build that executes nothing has: it keeps no documents.
pub(crate) struct DocumentCache(DocumentCacheOptions);

impl DocumentCache {
    pub(crate) fn new(options: DocumentCacheOptions) -> Self {
        Self(options)
    }

    pub(crate) fn get(&self, _query: &str) -> Option<Arc<KnownDocument>> {
        None
    }

    pub(crate) fn insert(&self, _query: String, document: Passed) -> Arc<KnownDocument> {
        Arc::new(KnownDocument::new(document))
    }

    #[cfg(feature = "persisted-queries")]
    pub(crate) fn get_hash(&self, _hash: &QueryHash) -> Option<Arc<KnownDocument>> {
        None
    }

    #[cfg(feature = "persisted-queries")]
    pub(crate) fn insert_hash(
        &self,
        _hash: QueryHash,
        _query_len: usize,
        document: Passed,
    ) -> (Arc<KnownDocument>, bool) {
        (Arc::new(KnownDocument::new(document)), false)
    }

    pub(crate) fn takes(&self, query_len: usize) -> bool {
        query_len <= self.0.query_bytes
    }
}
