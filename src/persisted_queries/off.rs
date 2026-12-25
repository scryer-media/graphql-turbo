// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::Arc;

use serde_core::{Serialize, Serializer};

use super::{Lookup, Origin, PersistedQueryError, PersistedQueryEvent, only_hash};
use crate::{
    Extensions as RequestExtensions, Request,
    document_cache::{DocumentCache, KnownDocument, Passed},
    extensions::{BoxFuture, Extensions},
    members::transparent,
};

/// What a schema without the feature has: it takes no persisted queries.
pub(crate) struct Persisted;

impl Persisted {
    pub(crate) fn off() -> Self {
        Self
    }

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
        document: Passed,
        documents: &DocumentCache,
        _extensions: &Extensions,
    ) -> (Arc<KnownDocument>, Option<BoxFuture<'_, ()>>) {
        match origin {
            Origin::Text => (documents.insert(query, document), None),
        }
    }
}

/// What a request has in `extensions`.
#[derive(Default)]
pub(crate) struct Received(RequestExtensions);

transparent!(Received);

impl Received {
    pub(crate) fn only_hash(_text: &str) -> Option<Self> {
        None
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn put_into(self, request: &mut Request) {
        request.extensions = self.0;
    }
}

/// The extensions of a request, as they came in.
pub(crate) struct Sent<'a>(pub(crate) &'a Request);

impl Serialize for Sent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.extensions.serialize(serializer)
    }
}
