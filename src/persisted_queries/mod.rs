// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Queries that a request names by their hash.
//!
//! A client sends `{"persistedQuery": {"version": 1, "sha256Hash": "<hex>"}}` in
//! the `extensions` of a request, and may then leave out the text of the query.
//! What a schema makes of it is set with
//! [`SchemaBuilder::persisted_queries`](crate::SchemaBuilder::persisted_queries).
//!
//! This is the same for every transport, as it is a part of running a request.

use crate::{ErrorCode, Request, Response, ServerError};

#[cfg(feature = "persisted-queries")]
mod hash;
#[cfg(feature = "persisted-queries")]
mod manifest;
#[cfg(feature = "persisted-queries")]
mod mode;
#[cfg(not(feature = "persisted-queries"))]
mod off;
#[cfg(feature = "persisted-queries")]
mod received;

#[cfg(feature = "persisted-queries")]
pub use hash::QueryHash;
#[cfg(feature = "persisted-queries")]
pub use manifest::{
    LoadError, ManifestError, ManifestErrorCause, PersistedOperation, PersistedQueryList,
    PersistedQueryManifest,
};
#[cfg(feature = "persisted-queries")]
pub(crate) use mode::Persisted;
#[cfg(feature = "persisted-queries")]
pub use mode::{PersistedQueries, QueryStore};
#[cfg(not(feature = "persisted-queries"))]
pub(crate) use off::{Persisted, Received, Sent};
#[cfg(feature = "persisted-queries")]
pub(crate) use received::{Received, Sent};

/// The member of the extensions of a request that has the hash.
const EXTENSION: &str = "persistedQuery";

/// Why a request was refused for the persisted query it asks for, or for not
/// asking for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PersistedQueryError {
    /// Nothing is registered under the hash. The client is to send the text of
    /// the query with it.
    NotFound,
    /// The schema takes no persisted queries.
    NotSupported,
    /// The hash is not the one of the text that came with it.
    HashMismatch,
    /// Only the queries of a list run, and this is none of them.
    NotInList,
    /// The extension does not have the form it should: the version is not 1, or
    /// the hash is not 64 hexadecimal digits.
    Invalid,
}

impl PersistedQueryError {
    /// The `code` in the extensions of the error that the client gets.
    #[must_use]
    pub const fn code(self) -> ErrorCode {
        match self {
            Self::NotFound => ErrorCode::PersistedQueryNotFound,
            Self::NotSupported => ErrorCode::PersistedQueryNotSupported,
            Self::HashMismatch => ErrorCode::PersistedQueryHashMismatch,
            Self::NotInList => ErrorCode::PersistedQueryNotInList,
            Self::Invalid => ErrorCode::PersistedQueryInvalid,
        }
    }

    /// The message of that error. Clients compare the first two.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotFound => "PersistedQueryNotFound",
            Self::NotSupported => "PersistedQueryNotSupported",
            Self::HashMismatch => "The hash is not the one of the query.",
            Self::NotInList => "The query is not in the list of queries that this server runs.",
            Self::Invalid => "The extension `persistedQuery` is invalid.",
        }
    }

    pub(crate) fn into_response(self) -> Response {
        let error = ServerError::coded(self.code(), self.message(), None);
        Response::from_request_errors(vec![error])
    }
}

impl std::fmt::Display for PersistedQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PersistedQueryError {}

/// What became of a request for a persisted query. An extension hears of it in
/// [`Extension::persisted_query`](crate::extensions::Extension::persisted_query).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PersistedQueryEvent {
    /// The query is a known one.
    Hit,
    /// Nothing is registered under the hash, so the client got
    /// [`PersistedQueryError::NotFound`].
    Miss,
    /// The query came with its hash, is valid, and is kept from now on.
    Registered,
    /// The request was refused for another reason. This one is never
    /// [`PersistedQueryError::NotFound`].
    Refused(PersistedQueryError),
}

/// Where the document of a request comes from.
pub(crate) enum Origin {
    /// From the text of the query, or it is there already.
    Text,
    /// It was checked before.
    #[cfg(feature = "persisted-queries")]
    Known(std::sync::Arc<crate::document_cache::KnownDocument>),
    /// From the text of the query, which has this hash.
    #[cfg(feature = "persisted-queries")]
    New {
        hash: QueryHash,
        /// Whether the text comes from the [`QueryStore`].
        fetched: bool,
    },
}

/// What is known of the origin of a request at once.
pub(crate) enum Lookup<'a> {
    Done(Result<Origin, PersistedQueryError>),
    /// The [`QueryStore`] has to be asked.
    #[cfg(feature = "persisted-queries")]
    Store(crate::extensions::BoxFuture<'a, Result<Origin, PersistedQueryError>>),
    #[cfg(not(feature = "persisted-queries"))]
    #[allow(dead_code)]
    Never(std::convert::Infallible, std::marker::PhantomData<&'a ()>),
}

/// Whether a request leaves the query to its hash.
pub(crate) fn only_hash(request: &Request) -> bool {
    #[cfg(feature = "persisted-queries")]
    let hash = request.persisted_query.is_some();
    #[cfg(not(feature = "persisted-queries"))]
    let hash = false;
    request.query.is_empty()
        && request.parsed_query.is_none()
        && (hash || request.extensions.contains_key(EXTENSION))
}
