// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::convert::Infallible;

use axum::{
    body::Body,
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use graphql_turbo::http::ResponseBody;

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

/// The body of an answer of the core in the type of the server.
pub(crate) fn body(body: ResponseBody) -> Body {
    match body {
        ResponseBody::Full(body) => Body::from(body),
        ResponseBody::Stream(parts) => Body::from_stream(parts.map(Ok::<_, Infallible>)),
    }
}
