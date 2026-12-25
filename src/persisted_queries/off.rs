use std::sync::Arc;

use graphql_turbo_parser::types::ExecutableDocument;

use super::{Origin, PersistedQueryError, PersistedQueryEvent, only_hash};
use crate::{
    Request,
    document_cache::{DocumentCache, KnownDocument},
    extensions::Extensions,
};

/// What a schema without the feature has: it takes no persisted queries.
#[derive(Default)]
pub(crate) struct Persisted;

impl Persisted {
    #[allow(clippy::unused_async)]
    pub(crate) async fn origin(
        &self,
        request: &mut Request,
        _documents: Option<&DocumentCache>,
        extensions: &Extensions,
    ) -> Result<Origin, PersistedQueryError> {
        if only_hash(request) {
            let error = PersistedQueryError::NotSupported;
            extensions.persisted_query(PersistedQueryEvent::Refused(error));
            return Err(error);
        }
        Ok(Origin::Text)
    }

    #[allow(clippy::unused_async)]
    pub(crate) async fn remember(
        &self,
        origin: Origin,
        query: String,
        document: Arc<ExecutableDocument>,
        documents: &DocumentCache,
        _extensions: &Extensions,
    ) -> Arc<KnownDocument> {
        match origin {
            Origin::Text => documents.insert(query, document),
        }
    }
}
