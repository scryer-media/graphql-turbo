// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use axum::{
    body::Body,
    response::{IntoResponse, Response},
};

/// Responder for a GraphQL response.
///
/// This contains a batch response, but since regular responses are a type of
/// batch response it works for both. The status and the content type are those that
/// the response has.
pub struct GraphQLResponse(pub graphql_turbo::BatchResponse);

impl From<graphql_turbo::Response> for GraphQLResponse {
    fn from(resp: graphql_turbo::Response) -> Self {
        Self(resp.into())
    }
}

impl From<graphql_turbo::BatchResponse> for GraphQLResponse {
    fn from(resp: graphql_turbo::BatchResponse) -> Self {
        Self(resp)
    }
}

impl IntoResponse for GraphQLResponse {
    fn into_response(self) -> Response {
        self.0.into_http().map(Body::from)
    }
}
