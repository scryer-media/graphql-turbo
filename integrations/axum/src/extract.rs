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
    body::{Body, HttpBody},
    extract::{FromRequest, Request},
    http::{self, request::Parts},
    response::IntoResponse,
};
use graphql_turbo::{
    BatchRequest, Data, ParseRequestError,
    futures_util::{TryStreamExt, future::BoxFuture},
    http::{
        JsonBody, RequestOptions, RequestRefusal, RequestSource, ResponseFormat, check_request,
        parse_query_string, receive_batch_body, response_format,
    },
};
use http_body_util::BodyExt;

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
            request: read_single(req),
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
        let options = options(req.extensions());
        Extract {
            request: read_batch(req, options),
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

/// The options refuse a list, so there is none here.
pub(crate) fn single(request: BatchRequest) -> Result<graphql_turbo::Request, RequestRefusal> {
    let format = match &request {
        BatchRequest::Single(request) => request.response_format,
        BatchRequest::Batch(_) => Default::default(),
    };
    request
        .into_single()
        .map_err(|error| RequestRefusal { error, format })
}

fn read_single(req: Request) -> BoxFuture<'static, Received<graphql_turbo::Request>> {
    let options = options(req.extensions()).allow_batch(false);
    let (parts, body) = req.into_parts();
    let incoming = Incoming::new(&parts, body, options);
    Box::pin(async move { single(incoming?.read().await?) })
}

fn read_batch(req: Request, options: RequestOptions) -> BoxFuture<'static, Received<BatchRequest>> {
    let (parts, body) = req.into_parts();
    let incoming = Incoming::new(&parts, body, options);
    Box::pin(async move { incoming?.read().await })
}

/// Puts data that comes from what is before the body into a request.
pub(crate) type RequestData = Arc<dyn Fn(&Parts, &mut Data) + Send + Sync>;

/// A request that may be read. What is before the body has been looked at and is
/// not kept, so the future that waits for the body is small.
pub(crate) struct Incoming {
    format: ResponseFormat,
    source: Source,
}

enum Source {
    QueryString(BatchRequest),
    Json(Body, RequestOptions),
    Multipart(BoxFuture<'static, Result<BatchRequest, ParseRequestError>>),
}

impl Incoming {
    pub(crate) fn new(parts: &Parts, body: Body, options: RequestOptions) -> Received<Self> {
        let accept = parts.headers.get_all(http::header::ACCEPT).into_iter();
        let format = response_format(accept.filter_map(|value| value.to_str().ok()), &options)?;
        match Source::new(parts, body, options) {
            Ok(source) => Ok(Self { format, source }),
            Err(error) => Err(RequestRefusal { error, format }),
        }
    }

    pub(crate) async fn read(self) -> Received<BatchRequest> {
        let format = self.format;
        let request = match self.source {
            Source::QueryString(request) => Ok(request),
            Source::Json(body, options) => read_json(body, options).await,
            Source::Multipart(request) => request.await,
        };
        match request {
            Ok(request) => Ok(request.response_format(format)),
            Err(error) => Err(RequestRefusal { error, format }),
        }
    }
}

impl Source {
    fn new(parts: &Parts, body: Body, options: RequestOptions) -> Result<Self, ParseRequestError> {
        let headers = &parts.headers;
        let all = || {
            headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes()))
        };
        Ok(
            match check_request(parts.method.as_str(), all(), &options)? {
                RequestSource::QueryString => {
                    let request = parse_query_string(parts.uri.query().unwrap_or_default())?;
                    Self::QueryString(request.conditional(all(), &options).into())
                }
                RequestSource::Json => Self::Json(body, options),
                RequestSource::Multipart => {
                    let content_type = headers
                        .get(http::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .map(ToString::to_string);
                    let body = TryStreamExt::map_err(body.into_data_stream(), body_error);
                    Self::Multipart(receive_batch_body(
                        content_type,
                        body.into_async_read(),
                        options,
                    ))
                }
            },
        )
    }
}

async fn read_json(
    mut body: Body,
    options: RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let mut json = JsonBody::default();
    while !body.is_end_stream()
        && let Some(frame) = body.frame().await
    {
        if let Ok(piece) = frame.map_err(body_error)?.into_data() {
            json.push(piece, &options)?;
        }
    }
    json.parse(&options)
}

/// What went wrong with a body that comes through other layers.
fn body_error(err: axum::Error) -> io::Error {
    let mut cause: Option<&(dyn Error + 'static)> = Some(&err);
    // The only errors without anything around them that are of this type are
    // those of a layer that decompresses. The ones of a connection are of hyper.
    let mut outer = true;
    while let Some(err) = cause {
        if err.is::<http_body_util::LengthLimitError>() {
            return io::Error::other(ParseRequestError::BodyTooLarge);
        }
        if outer && err.is::<io::Error>() {
            return io::Error::other(ParseRequestError::InvalidBodyEncoding);
        }
        outer &= err.is::<axum::Error>();
        cause = err.source();
    }
    io::Error::other(err.to_string())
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
}
