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
    error::InternalError, http, http::StatusCode, web::Bytes,
};
use futures_util::{StreamExt, TryStreamExt, future::LocalBoxFuture, stream};
use graphql_turbo::{
    BatchRequest, ParseRequestError,
    http::{
        JsonBody, MultipartOptions, RequestOptions, RequestRefusal, RequestSource, check_request,
        parse_query_string, receive_batch_body, response_format,
    },
};
use tokio::sync::mpsc;

/// Extractor for GraphQL request.
///
/// The [`RequestOptions`] come from the `app_data` of the application, the scope
/// or the resource. Where there are none, [`MultipartOptions`] in the `app_data`
/// are used for the limits of a multipart request.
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
        Box::pin(async move {
            let request = request.await?;
            let request = request.into_single().map_err(RequestRefusal::from);
            Ok(Self(request.map_err(reject)?))
        })
    }
}

/// Extractor for GraphQL batch request.
///
/// The [`RequestOptions`] come from the `app_data` of the application, the scope
/// or the resource. Where there are none, [`MultipartOptions`] in the `app_data`
/// are used for the limits of a multipart request.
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

pub(crate) fn options(req: &HttpRequest) -> RequestOptions {
    if let Some(options) = req.app_data::<RequestOptions>() {
        return options.clone();
    }
    let options = RequestOptions::default();
    match req.app_data::<MultipartOptions>() {
        Some(multipart) => options.multipart(*multipart),
        None => options,
    }
}

fn read(
    req: &HttpRequest,
    payload: &mut Payload,
    options: RequestOptions,
) -> LocalBoxFuture<'static, Result<BatchRequest>> {
    let headers = req.headers();
    let accept = headers.get_all(http::header::ACCEPT);
    let format = response_format(accept.filter_map(|value| value.to_str().ok()), &options);
    let format = match format {
        Ok(format) => format,
        Err(err) => return Box::pin(async move { Err(reject(err.into())) }),
    };
    let reject = move |error| reject(RequestRefusal { error, format });
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let all = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_bytes()));
    let source = check_request(req.method().as_str(), all, &options);
    let content_type = match source {
        Ok(RequestSource::Json) => None,
        Ok(RequestSource::Multipart) => content_type.map(ToString::to_string),
        Ok(RequestSource::QueryString) => {
            let request = parse_query_string(req.query_string());
            return Box::pin(async move {
                match request {
                    Ok(request) => Ok(request.response_format(format).into()),
                    Err(err) => Err(reject(err)),
                }
            });
        }
        Err(err) => return Box::pin(async move { Err(reject(err)) }),
    };

    let (tx, rx) = mpsc::channel(16);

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
        let request = if content_type.is_some() {
            let mut rx = rx;
            let body = stream::poll_fn(move |cx| rx.poll_recv(cx));
            let body = body.map_err(body_error).into_async_read();
            receive_batch_body(content_type, body, options).await
        } else {
            read_json(rx, options).await
        };
        match request {
            Ok(request) => Ok(request.response_format(format)),
            Err(err) => Err(reject(err)),
        }
    })
}

async fn read_json(
    mut pieces: mpsc::Receiver<Result<Bytes, PayloadError>>,
    options: RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let mut json = JsonBody::default();
    while let Some(piece) = pieces.recv().await {
        json.push(piece.map_err(body_error)?, &options)?;
    }
    json.parse(&options)
}

fn body_error(err: PayloadError) -> io::Error {
    match err {
        // The first two are of a decoder that decompresses, and the third is for a
        // body whose chunks are malformed. A connection that ends has no error in
        // `Incomplete`.
        PayloadError::Incomplete(Some(_))
        | PayloadError::Io(_)
        | PayloadError::EncodingCorrupted => {
            io::Error::other(ParseRequestError::InvalidBodyEncoding)
        }
        PayloadError::Incomplete(None) => io::Error::from(ErrorKind::UnexpectedEof),
        PayloadError::Overflow => io::Error::other(ParseRequestError::BodyTooLarge),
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
fn reject(refusal: RequestRefusal) -> Error {
    let response = respond(refusal.to_response().into());
    InternalError::from_response(refusal.error, response).into()
}

/// The core has the types of another version of `http`.
fn status(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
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
        respond(self.0)
    }
}

fn respond(response: graphql_turbo::BatchResponse) -> HttpResponse {
    let mut builder = HttpResponse::build(status(response.http_status().as_u16()));

    if let Some(cache_control) = response.cache_control_header() {
        builder.append_header((http::header::CACHE_CONTROL, cache_control.as_ref()));
        if response.is_ok() {
            // A cache is not to give it to a client that wants another type.
            builder.append_header((http::header::VARY, "accept"));
        }
    }

    let headers = response.http_headers_iter();
    let mut resp = builder
        .content_type(response.content_type())
        .body(response.into_json_text());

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
