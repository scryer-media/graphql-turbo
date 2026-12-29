// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{io, pin::pin, str::FromStr};

use actix_http::{
    body::BoxBody,
    error::PayloadError,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use actix_web::{
    Error, FromRequest, HttpRequest, HttpResponse, Responder, Result, dev::Payload,
    error::InternalError, http::StatusCode,
};
use futures_util::{
    StreamExt,
    future::{Either, LocalBoxFuture, select},
    stream,
};
use graphql_turbo::{
    ParseRequestError,
    http::{
        HttpResponse as Answer, IncomingRequest, RefusedBody, RequestBody, RequestHead,
        RequestHeaders, RequestOptions, RequestRefusal, ResponseBody,
    },
    runtime::Runtime,
};
use tokio::sync::mpsc;

/// How many pieces of a body wait to be read. Nothing more is taken from the client then.
const MAX_WAITING: usize = 16;

/// Extractor for GraphQL request.
///
/// The [`RequestOptions`] come from the `app_data` of the application, the scope
/// or the resource.
pub struct GraphQLRequest(pub graphql_turbo::Request);

impl GraphQLRequest {
    /// Unwraps the value to `graphql_turbo::Request`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::Request {
        self.0
    }
}

impl FromRequest for GraphQLRequest {
    type Error = Error;
    type Future = LocalBoxFuture<'static, Result<Self>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let request = incoming(req, payload, options(req));
        Box::pin(async move { Ok(Self(request?.single().await.map_err(reject)?)) })
    }
}

/// Extractor for GraphQL batch request.
///
/// The [`RequestOptions`] come from the `app_data` of the application, the scope
/// or the resource.
pub struct GraphQLBatchRequest(pub graphql_turbo::BatchRequest);

impl GraphQLBatchRequest {
    /// Unwraps the value to `graphql_turbo::BatchRequest`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::BatchRequest {
        self.0
    }
}

impl FromRequest for GraphQLBatchRequest {
    type Error = Error;
    type Future = LocalBoxFuture<'static, Result<Self>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let request = incoming(req, payload, options(req));
        Box::pin(async move { Ok(Self(request?.batch().await.map_err(reject)?)) })
    }
}

pub(crate) fn options(req: &HttpRequest) -> RequestOptions {
    req.app_data().cloned().unwrap_or_default()
}

/// The head of a request in the types of the core.
pub(crate) fn head(req: &HttpRequest) -> RequestHead<'_, Headers<'_>> {
    RequestHead::new(
        req.method().as_str(),
        req.query_string(),
        Headers(req.headers()),
    )
    .authority(req.uri().authority().map(|authority| authority.as_str()))
    // For the `client_disconnect_timeout`, actix-web reads what is left of a body that was
    // dropped.
    .refused_body(RefusedBody::Drop)
}

pub(crate) struct Headers<'a>(&'a HeaderMap);

impl RequestHeaders for Headers<'_> {
    fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let headers = self.0.iter();
        headers.map(|(name, value)| (name.as_str(), value.as_bytes()))
    }
}

pub(crate) fn incoming(
    req: &HttpRequest,
    payload: &mut Payload,
    options: RequestOptions,
) -> Result<IncomingRequest> {
    let body = || body(payload.take());
    IncomingRequest::new(&head(req), options, &Runtime::tokio(), body).map_err(reject)
}

/// A payload is not `Send`, which the core needs. So a task of this thread reads it, and
/// ends when the body is not read to its end.
fn body(mut payload: Payload) -> RequestBody {
    let (tx, mut rx) = mpsc::channel(MAX_WAITING);
    actix_web::rt::spawn(async move {
        // What is dropped here, after the reader is gone, is of no use to anyone.
        while let Either::Left((Some(piece), _)) = select(payload.next(), pin!(tx.closed())).await {
            if tx.send(piece.map_err(body_error)).await.is_err() {
                return;
            }
        }
    });
    stream::poll_fn(move |cx| rx.poll_recv(cx)).boxed()
}

fn body_error(err: PayloadError) -> ParseRequestError {
    let err = match err {
        // The first two are of a decoder that decompresses, and the third is for a
        // body whose chunks are malformed. A connection that ends has no error in
        // `Incomplete`.
        PayloadError::Incomplete(Some(_))
        | PayloadError::Io(_)
        | PayloadError::EncodingCorrupted => return ParseRequestError::InvalidBodyEncoding,
        PayloadError::Overflow => return ParseRequestError::BodyTooLarge,
        PayloadError::Incomplete(None) => io::Error::from(io::ErrorKind::UnexpectedEof),
        PayloadError::UnknownLength => io::Error::other("a payload length is unknown"),
        // Among them what HTTP/2 says, which an application turns on in actix-web.
        _ => io::Error::other(err),
    };
    ParseRequestError::Io(err)
}

/// The response to a request that cannot be read.
pub(crate) fn reject(refusal: RequestRefusal) -> Error {
    let response = respond(refusal.to_http());
    InternalError::from_response(refusal.error, response).into()
}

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

impl Responder for GraphQLResponse {
    type Body = BoxBody;

    fn respond_to(self, _req: &HttpRequest) -> HttpResponse {
        respond(self.0.into_http().map(ResponseBody::Full))
    }
}

/// The core has the types of another version of `http`.
pub(crate) fn respond(answer: Answer<ResponseBody>) -> HttpResponse {
    let status = StatusCode::from_u16(answer.status().as_u16());
    let mut response = HttpResponse::build(status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    for (name, value) in answer.headers() {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_str(name.as_str()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            response.append_header((name, value));
        }
    }
    match answer.into_body() {
        ResponseBody::Full(body) => response.body(body),
        ResponseBody::Stream(parts) => response.streaming(parts.map(Ok::<_, Error>)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An error of the connection is no body that cannot be decoded.
    #[test]
    fn an_ended_connection_is_no_body_that_cannot_be_decoded() {
        let ParseRequestError::Io(err) = body_error(PayloadError::Incomplete(None)) else {
            panic!("this is an error of the connection")
        };
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        let decoder = io::Error::from(io::ErrorKind::UnexpectedEof);
        let decoder = body_error(PayloadError::Incomplete(Some(decoder)));
        assert!(matches!(decoder, ParseRequestError::InvalidBodyEncoding));
    }
}
