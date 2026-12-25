use std::{
    future::Future,
    io::{self, ErrorKind},
    pin::Pin,
    str::FromStr,
};

use actix_http::{
    body::BoxBody,
    error::PayloadError,
    header::{HeaderName, HeaderValue},
};
use actix_web::{
    Error, FromRequest, HttpRequest, HttpResponse, Responder, Result,
    dev::Payload,
    http,
    http::{Method, StatusCode},
};
use futures_util::{
    StreamExt, TryStreamExt,
    future::{self, FutureExt},
};
use graphql_turbo::{ParseRequestError, http::MultipartOptions};

/// Extractor for GraphQL request.
///
/// `graphql_turbo::http::MultipartOptions` allows to configure extraction
/// process.
pub struct GraphQLRequest(pub graphql_turbo::Request);

impl GraphQLRequest {
    /// Unwraps the value to `graphql_turbo::Request`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::Request {
        self.0
    }
}

type BatchToRequestMapper =
    fn(<<GraphQLBatchRequest as FromRequest>::Future as Future>::Output) -> Result<GraphQLRequest>;

impl FromRequest for GraphQLRequest {
    type Error = Error;
    type Future = future::Map<<GraphQLBatchRequest as FromRequest>::Future, BatchToRequestMapper>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        GraphQLBatchRequest::from_request(req, payload).map(|res| {
            Ok(Self(
                res?.0
                    .into_single()
                    .map_err(actix_web::error::ErrorBadRequest)?,
            ))
        })
    }
}

/// Extractor for GraphQL batch request.
///
/// `graphql_turbo::http::MultipartOptions` allows to configure extraction
/// process.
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
    type Future = Pin<Box<dyn Future<Output = Result<GraphQLBatchRequest>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let config = req
            .app_data::<MultipartOptions>()
            .cloned()
            .unwrap_or_default();

        if req.method() == Method::GET {
            let res = graphql_turbo::http::parse_query_string(req.query_string())
                .map_err(io::Error::other);
            Box::pin(async move { Ok(Self(graphql_turbo::BatchRequest::Single(res?))) })
        } else if req.method() == Method::POST {
            let content_type = req
                .headers()
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.to_string());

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
                Ok(GraphQLBatchRequest(
                    graphql_turbo::http::receive_batch_body(
                        content_type,
                        rx.map_err(|e| match e {
                            PayloadError::Incomplete(Some(e)) | PayloadError::Io(e) => e,
                            PayloadError::Incomplete(None) => {
                                io::Error::from(ErrorKind::UnexpectedEof)
                            }
                            PayloadError::EncodingCorrupted => io::Error::new(
                                ErrorKind::InvalidData,
                                "cannot decode content-encoding",
                            ),
                            PayloadError::Overflow => io::Error::new(
                                ErrorKind::InvalidData,
                                "a payload reached size limit",
                            ),
                            PayloadError::UnknownLength => {
                                io::Error::other("a payload length is unknown")
                            }
                            #[cfg(feature = "http2")]
                            PayloadError::Http2Payload(e) if e.is_io() => e.into_io().unwrap(),
                            #[cfg(feature = "http2")]
                            PayloadError::Http2Payload(e) => io::Error::other(e),
                            _ => io::Error::other(e),
                        })
                        .into_async_read(),
                        config,
                    )
                    .await
                    .map_err(|err| match err {
                        ParseRequestError::PayloadTooLarge => {
                            actix_web::error::ErrorPayloadTooLarge(err)
                        }
                        ParseRequestError::UnsupportedMultipart => {
                            actix_web::error::ErrorUnsupportedMediaType(err)
                        }
                        _ => actix_web::error::ErrorBadRequest(err),
                    })?,
                ))
            })
        } else {
            Box::pin(async move {
                Err(actix_web::error::ErrorMethodNotAllowed(
                    "GraphQL only supports GET and POST requests",
                ))
            })
        }
    }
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
        let mut builder = HttpResponse::build(StatusCode::OK);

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
