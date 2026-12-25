use std::{
    io::{self, ErrorKind},
    str::FromStr,
};

use actix_http::{
    body::BoxBody,
    error::PayloadError,
    header::{HeaderName, HeaderValue},
};
use actix_web::{
    Error, FromRequest, HttpRequest, HttpResponse, Responder, Result, dev::Payload,
    error::InternalError, http, http::StatusCode,
};
use futures_util::{StreamExt, TryStreamExt, future::LocalBoxFuture};
use graphql_turbo::{
    BatchRequest, ParseRequestError,
    http::{RequestOptions, RequestSource, check_request, parse_query_string, receive_batch_body},
};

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
        let request = read(req, payload, options(req).allow_batch(false));
        Box::pin(async move { Ok(Self(request.await?.into_single().map_err(reject)?)) })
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
        let request = read(req, payload, options(req));
        Box::pin(async move { Ok(Self(request.await?)) })
    }
}

fn options(req: &HttpRequest) -> RequestOptions {
    req.app_data::<RequestOptions>()
        .cloned()
        .unwrap_or_default()
}

fn read(
    req: &HttpRequest,
    payload: &mut Payload,
    options: RequestOptions,
) -> LocalBoxFuture<'static, Result<BatchRequest>> {
    let headers = req.headers();
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let has_header = |name: &str| headers.get(name).is_some_and(|value| !value.is_empty());
    let source = check_request(req.method().as_str(), content_type, &has_header, &options);
    let content_type = match source {
        Ok(RequestSource::Body) => content_type.map(ToString::to_string),
        Ok(RequestSource::QueryString) => {
            let request = parse_query_string(req.query_string());
            return Box::pin(async move { request.map(BatchRequest::Single).map_err(reject) });
        }
        Err(err) => return Box::pin(async move { Err(reject(err)) }),
    };

    let (tx, rx) = async_channel::bounded(16);

    // Payload is !Send so we create indirection with a channel
    let mut payload = payload.take();
    actix_web::rt::spawn(async move {
        while let Some(item) = payload.next().await {
            if tx.send(item).await.is_err() {
                return;
            }
        }
    });

    Box::pin(async move {
        let body = rx.map_err(body_error).into_async_read();
        receive_batch_body(content_type, body, options)
            .await
            .map_err(reject)
    })
}

fn body_error(err: PayloadError) -> io::Error {
    match err {
        PayloadError::Incomplete(Some(e)) | PayloadError::Io(e) => e,
        PayloadError::Incomplete(None) => io::Error::from(ErrorKind::UnexpectedEof),
        PayloadError::EncodingCorrupted => {
            io::Error::new(ErrorKind::InvalidData, "cannot decode content-encoding")
        }
        PayloadError::Overflow => {
            io::Error::new(ErrorKind::InvalidData, "a payload reached size limit")
        }
        PayloadError::UnknownLength => io::Error::other("a payload length is unknown"),
        #[cfg(feature = "http2")]
        PayloadError::Http2Payload(e) if e.is_io() => {
            e.into_io().unwrap_or_else(|| ErrorKind::Other.into())
        }
        #[cfg(feature = "http2")]
        PayloadError::Http2Payload(e) => io::Error::other(e),
        _ => io::Error::other(err),
    }
}

/// The response to a request that cannot be read.
fn reject(err: ParseRequestError) -> Error {
    let status = status(err.http_status().as_u16());
    if matches!(err, ParseRequestError::UnsupportedMethod) {
        let response = HttpResponse::build(status)
            .insert_header((http::header::ALLOW, ParseRequestError::ALLOWED_METHODS))
            .content_type("text/plain; charset=utf-8")
            .body(err.to_string());
        InternalError::from_response(err, response).into()
    } else {
        InternalError::new(err, status).into()
    }
}

/// The core has the types of another version of `http`.
fn status(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// Responder for a GraphQL response.
///
/// This contains a batch response, but since regular responses are a type of
/// batch response it works for both.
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
        let mut builder = HttpResponse::build(status(self.0.http_status().as_u16()));

        if self.0.is_ok()
            && let Some(cache_control) = self.0.cache_control().value()
        {
            builder.append_header((http::header::CACHE_CONTROL, cache_control));
        }

        let headers = self.0.http_headers_iter();
        let mut resp = builder
            .content_type("application/graphql-response+json")
            .body(self.0.into_json_text());

        for (name, value) in headers {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_str(name.as_str()),
                HeaderValue::from_bytes(value.as_bytes()),
            ) {
                resp.headers_mut().append(name, value);
            }
        }

        resp
    }
}
