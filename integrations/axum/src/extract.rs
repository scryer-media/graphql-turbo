// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    error::Error,
    future::Future,
    io,
    marker::PhantomData,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    body::Body,
    extract::{FromRequest, Request},
    http::{self, HeaderMap, Version, request::Parts},
    response::IntoResponse,
};
use futures_util::StreamExt;
use graphql_turbo::{
    BatchRequest, Data, ParseRequestError,
    futures_util::future::BoxFuture,
    http::{IncomingRequest, RequestBody, RequestHead, RequestOptions, RequestRefusal, RestOfBody},
    runtime::{TokioSpawner, TokioTimer},
};

/// Extractor for GraphQL request.
///
/// The [`RequestOptions`] come from the layer
/// [`GraphQLOptions`](crate::GraphQLOptions).
pub struct GraphQLRequest<R = rejection::GraphQLRejection>(
    pub graphql_turbo::Request,
    PhantomData<R>,
);

impl<R> GraphQLRequest<R> {
    /// Unwraps the value to `graphql_turbo::Request`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::Request {
        self.0
    }
}

/// Rejection response types.
pub mod rejection {
    use std::fmt::{self, Display, Formatter};

    use axum::response::{IntoResponse, Response};
    use graphql_turbo::http::RequestRefusal;
    #[cfg(feature = "ws")]
    use graphql_turbo::http::WebSocketRefusal;

    use crate::GraphQLResponse;

    /// Rejection used for [`GraphQLRequest`](crate::GraphQLRequest). It answers with a
    /// GraphQL response that has the error.
    #[derive(Debug)]
    pub struct GraphQLRejection(pub RequestRefusal);

    impl Display for GraphQLRejection {
        fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
            self.0.fmt(f)
        }
    }

    impl std::error::Error for GraphQLRejection {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.0.source()
        }
    }

    impl IntoResponse for GraphQLRejection {
        fn into_response(self) -> Response {
            GraphQLResponse::from(self.0.to_response()).into_response()
        }
    }

    impl From<RequestRefusal> for GraphQLRejection {
        fn from(refusal: RequestRefusal) -> Self {
            GraphQLRejection(refusal)
        }
    }

    /// Rejection used for [`GraphQLProtocol`](crate::GraphQLProtocol). Its response says in
    /// words why there is no connection.
    #[cfg(feature = "ws")]
    #[derive(Debug)]
    pub struct WebSocketRejection(pub WebSocketRefusal);

    #[cfg(feature = "ws")]
    impl Display for WebSocketRejection {
        fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
            self.0.fmt(f)
        }
    }

    #[cfg(feature = "ws")]
    impl std::error::Error for WebSocketRejection {}

    #[cfg(feature = "ws")]
    impl IntoResponse for WebSocketRejection {
        fn into_response(self) -> Response {
            self.0.to_response().map(crate::response::body)
        }
    }
}

impl<S, R> FromRequest<S> for GraphQLRequest<R>
where
    S: Send + Sync,
    R: IntoResponse + From<RequestRefusal>,
{
    type Rejection = R;

    fn from_request(
        req: Request,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        Extract {
            request: single(req),
            finish: |request| Ok(Self(request?, PhantomData)),
        }
    }
}

/// Extractor for GraphQL batch request.
///
/// The [`RequestOptions`] come from the layer
/// [`GraphQLOptions`](crate::GraphQLOptions).
pub struct GraphQLBatchRequest<R = rejection::GraphQLRejection>(pub BatchRequest, PhantomData<R>);

impl<R> GraphQLBatchRequest<R> {
    /// Unwraps the value to `graphql_turbo::BatchRequest`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::BatchRequest {
        self.0
    }
}

impl<S, R> FromRequest<S> for GraphQLBatchRequest<R>
where
    S: Send + Sync,
    R: IntoResponse + From<RequestRefusal>,
{
    type Rejection = R;

    fn from_request(
        req: Request,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        Extract {
            request: batch(req),
            finish: |request| Ok(Self(request?, PhantomData)),
        }
    }
}

type Received<T> = Result<T, RequestRefusal>;

/// The future of an extractor. An application has its own copy of it for each
/// type of state and of rejection, so it does nothing but name the result.
struct Extract<T, O> {
    request: BoxFuture<'static, Received<T>>,
    finish: fn(Received<T>) -> O,
}

impl<T, O> Future for Extract<T, O> {
    type Output = O;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<O> {
        match self.request.as_mut().poll(cx) {
            Poll::Ready(request) => Poll::Ready((self.finish)(request)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// The options that a layer put into the request.
pub(crate) fn options(extensions: &http::Extensions) -> RequestOptions {
    extensions
        .get::<RequestOptions>()
        .cloned()
        .unwrap_or_default()
}

/// The head of a request in the types of the core.
pub(crate) fn head(parts: &Parts) -> RequestHead<'_, &HeaderMap> {
    RequestHead {
        method: parts.method.as_str(),
        query: parts.uri.query().unwrap_or_default(),
        authority: parts.uri.authority().map(|authority| authority.as_str()),
        headers: &parts.headers,
    }
}

fn body(body: Body) -> RequestBody {
    let pieces = body.into_data_stream();
    pieces.map(|piece| piece.map_err(body_error)).boxed()
}

fn incoming(req: Request) -> Received<IncomingRequest> {
    let (parts, content) = req.into_parts();
    let options = options(&parts.extensions);
    read(&parts, options, content)
}

/// What a request with this head is.
pub(crate) fn read(
    parts: &Parts,
    options: RequestOptions,
    content: Body,
) -> Received<IncomingRequest> {
    // Only one stream of a connection with HTTP/2 ends when a body is dropped, and the
    // client still gets the answer. With HTTP/1 the server closes the connection.
    let rest: fn(RestOfBody) = match parts.version {
        Version::HTTP_2 => drop,
        _ => |rest| rest.discard(TokioSpawner::default(), TokioTimer::default()),
    };
    IncomingRequest::with_rest(&head(parts), options, || body(content), rest)
}

fn single(req: Request) -> BoxFuture<'static, Received<graphql_turbo::Request>> {
    let incoming = incoming(req);
    Box::pin(async move { incoming?.single().await })
}

fn batch(req: Request) -> BoxFuture<'static, Received<BatchRequest>> {
    let incoming = incoming(req);
    Box::pin(async move { incoming?.batch().await })
}

/// Puts data that comes from what is before the body into a request.
pub(crate) type RequestData = Arc<dyn Fn(&Parts, &mut Data) + Send + Sync>;

/// What went wrong with a body that comes through other layers.
fn body_error(err: axum::Error) -> ParseRequestError {
    let mut cause: Option<&(dyn Error + 'static)> = Some(&err);
    // The only errors without anything around them that are of this type are
    // those of a layer that decompresses. The ones of a connection are of hyper.
    let mut outer = true;
    let mut kind = io::ErrorKind::Other;
    while let Some(err) = cause {
        if err.is::<http_body_util::LengthLimitError>() {
            return ParseRequestError::BodyTooLarge;
        }
        if let Some(err) = err.downcast_ref::<io::Error>() {
            if outer {
                return ParseRequestError::InvalidBodyEncoding;
            }
            kind = err.kind();
        }
        outer &= err.is::<axum::Error>();
        cause = err.source();
    }
    ParseRequestError::Io(io::Error::new(kind, err))
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use graphql_turbo::futures_util::FutureExt;

    use super::*;

    fn rejection(request: Request) -> axum::response::Response {
        let extracted = <GraphQLRequest>::from_request(request, &()).now_or_never();
        extracted.unwrap().err().unwrap().into_response()
    }

    fn post(body: &'static str, options: RequestOptions) -> Request {
        Request::post("/")
            .header("content-type", "application/json")
            .extension(options)
            .body(Body::from(body))
            .unwrap()
    }

    #[test]
    fn test_batches() {
        let batch = |max, body| {
            let options = RequestOptions::default().max_batch_size(max);
            <GraphQLBatchRequest>::from_request(post(body, options), &())
                .now_or_never()
                .unwrap()
                .map_err(|err| err.into_response().status())
        };
        const TWO: &str = r#"[{"query":"{ a }"},{"query":"{ b }"}]"#;
        assert_eq!(batch(2, TWO).ok().unwrap().0.iter().count(), 2);
        assert_eq!(batch(1, TWO).err().unwrap(), 422);

        // A single request is not found out after reading all of them.
        let response = rejection(post(r#"[{"query":"{ a }"},"#, RequestOptions::default()));
        let body = to_bytes(response.into_body(), usize::MAX).now_or_never();
        let body = body.unwrap().unwrap();
        assert!(body.starts_with(br#"{"errors":[{"message":"Batch requests are not supported"#));
    }

    #[test]
    fn test_rejections() {
        for (request, status, message) in [
            (
                Request::get("/?variables=%7Bhunter2").header("x-graphql-turbo-preflight", "1"),
                400,
                "Invalid request: the parameter `variables` is invalid: ",
            ),
            (
                Request::get("/?query=hunter2"),
                400,
                "This request could come from any web page.",
            ),
            (
                Request::post("/").header("content-type", "application/json"),
                400,
                "Invalid request: ",
            ),
            (Request::post("/"), 415, "The content type has to be "),
            (
                Request::post("/").header("content-type", "text/plain"),
                415,
                "The content type has to be ",
            ),
            (Request::put("/"), 405, "GraphQL only supports "),
        ] {
            let request = request.body(Body::from("{hunter2")).unwrap();
            let response = rejection(request);
            assert_eq!(response.status(), status);
            assert_eq!(
                response
                    .headers()
                    .get("allow")
                    .map(|value| value.as_bytes()),
                (status == 405).then_some(&b"GET, POST"[..])
            );
            let body = to_bytes(response.into_body(), usize::MAX).now_or_never();
            let body = String::from_utf8(body.unwrap().unwrap().to_vec()).unwrap();
            assert!(
                body.starts_with(&format!(r#"{{"errors":[{{"message":"{message}"#)),
                "{body}"
            );
            for wrong in ["hunter2", "InvalidRequest"] {
                assert!(!body.contains(wrong), "{body}");
            }
        }

        for (err, status) in [
            (ParseRequestError::PayloadTooLarge(1), 413),
            (ParseRequestError::UnsupportedMultipart, 415),
        ] {
            let response = rejection::GraphQLRejection(err.into()).into_response();
            assert_eq!(response.status(), status);
        }
    }

    /// What a connection says has something around the error, as hyper has. That of a
    /// layer that decompresses has nothing.
    #[test]
    fn an_ended_connection_is_no_body_that_cannot_be_decoded() {
        #[derive(Debug)]
        struct Around(io::Error);

        impl std::fmt::Display for Around {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("connection error")
            }
        }

        impl Error for Around {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }

        let ended = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let ParseRequestError::Io(err) = body_error(axum::Error::new(Around(ended()))) else {
            panic!("this is an error of the connection")
        };
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        let decoder = body_error(axum::Error::new(ended()));
        assert!(matches!(decoder, ParseRequestError::InvalidBodyEncoding));
    }
}
