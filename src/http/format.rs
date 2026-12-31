// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

pub(super) const GRAPHQL_RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
pub(super) const JSON: &str = "application/json; charset=utf-8";

/// Which content type a GraphQL response has.
///
/// The one of a response with a status from 200 to 299 is what the client prefers.
/// For any other status it is `application/graphql-response+json` if the client
/// accepts that at all, as the
/// [specification](https://http-spec.graphql.org/September2026/#sec-Status-Codes) wants it: with
/// `application/json` such a response could be one of a proxy that knows nothing
/// of GraphQL.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResponseFormat {
    /// `application/graphql-response+json`, whatever the status is.
    GraphqlResponse,
    /// `application/json`, but `application/graphql-response+json` if the status
    /// is that of an error. This is for a client that accepts both and does not
    /// prefer the second one.
    #[default]
    Json,
    /// `application/json`, whatever the status is, for a client that does not
    /// accept the other type.
    JsonOnly,
    /// `application/json`, and status 200 for every GraphQL request that could be
    /// read, also if it was refused. See
    /// [`RequestOptions::legacy_status`](super::RequestOptions::legacy_status).
    LegacyJson,
}

impl ResponseFormat {
    /// The value of the header `Content-Type` for a response with this status.
    #[must_use]
    pub fn content_type(self, status: http::StatusCode) -> &'static str {
        match self {
            Self::Json if status.is_success() => JSON,
            Self::Json | Self::GraphqlResponse => GRAPHQL_RESPONSE,
            Self::JsonOnly | Self::LegacyJson => JSON,
        }
    }
}

/// What the options say of statuses that are 200 without them. A request brings it to its
/// response, as it does the [`ResponseFormat`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Statuses {
    /// See [`RequestOptions::partial_success_status`](super::RequestOptions::partial_success_status).
    pub(crate) partial_success: bool,
    /// See [`RequestOptions::persisted_query_status`](super::RequestOptions::persisted_query_status).
    pub(crate) persisted_query: bool,
}
