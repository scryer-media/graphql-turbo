use std::sync::Arc;

use graphql_turbo_parser::types::ExecutableDocument;

use super::{Lookup, Origin, PersistedQueryError, PersistedQueryEvent, only_hash};
use crate::{
    Request,
    document_cache::{DocumentCache, KnownDocument},
    extensions::{BoxFuture, Extensions},
};

/// What a schema without the feature has: it takes no persisted queries.
#[derive(Default)]
pub(crate) struct Persisted;

impl Persisted {
    pub(crate) fn origin<'a>(
        &'a self,
        request: &'a mut Request,
        _documents: Option<&'a DocumentCache>,
        extensions: &'a Extensions,
    ) -> Lookup<'a> {
        if only_hash(request) {
            let error = PersistedQueryError::NotSupported;
            extensions.persisted_query(PersistedQueryEvent::Refused(error));
            return Lookup::Done(Err(error));
        }
        Lookup::Done(Ok(Origin::Text))
    }

    pub(crate) fn remember(
        &self,
        origin: Origin,
        query: String,
        document: Arc<ExecutableDocument>,
        documents: &DocumentCache,
        _extensions: &Extensions,
    ) -> (Arc<KnownDocument>, Option<BoxFuture<'_, ()>>) {
        match origin {
            Origin::Text => (documents.insert(query, document), None),
        }
    }
}
