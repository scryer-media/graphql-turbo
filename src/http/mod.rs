//! A helper module that supports HTTP

mod accept;
#[cfg(feature = "graphiql")]
mod graphiql_source;
#[cfg(feature = "multipart")]
mod multipart;
mod multipart_options;
#[cfg(feature = "multipart")]
mod multipart_reader;
#[cfg(feature = "multipart")]
#[allow(unsafe_code)]
mod multipart_scan;
mod multipart_subscribe;
mod query_string;
mod request_options;
mod websocket;

use std::pin::{Pin, pin};

pub use accept::{RequestRefusal, ResponseFormat, response_format};
use futures_util::{
    future::BoxFuture,
    io::{AsyncRead, AsyncReadExt},
};
#[cfg(feature = "graphiql")]
pub use graphiql_source::{Credentials, GraphiQLSource};
use graphql_turbo_value::{Extensions, json};
pub use multipart_options::MultipartOptions;
pub use multipart_subscribe::{create_multipart_mixed_stream, is_accept_multipart_mixed};
use query_string::ParameterError;
use request_options::BodyType;
pub use request_options::{RequestOptions, RequestSource, check_request};
pub use websocket::{
    ALL_WEBSOCKET_PROTOCOLS, ClientMessage, DEFAULT_CONNECTION_INIT_TIMEOUT, DefaultOnConnInitType,
    DefaultOnPingType, Protocols as WebSocketProtocols, WebSocket, WsMessage,
    default_on_connection_init, default_on_ping,
};

use crate::{BatchRequest, ParseRequestError, Request, request::BatchVisitor};

/// Parse a GraphQL request from the query string of a `GET` request.
///
/// Such a request can only have a query, never a mutation or a subscription. See
/// [`Request::queries_only`].
pub fn parse_query_string(input: &str) -> Result<Request, ParseRequestError> {
    let invalid = |err: ParameterError| match err {
        ParameterError::Invalid(_, json) if json.kind() != json::ErrorKind::Structure => {
            ParseRequestError::InvalidRequest(Box::new(err))
        }
        _ => ParseRequestError::NotARequest(Box::new(err)),
    };
    let request = query_string::Parameters::parse(input).map_err(invalid)?;
    let variables = request
        .variables
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| invalid(ParameterError::Invalid("variables", err)))?
        .unwrap_or_default();
    let extensions: Extensions = request
        .extensions
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| invalid(ParameterError::Invalid("extensions", err)))?
        .unwrap_or_default();
    let query = match request.query {
        Some(query) => query,
        // As in JSON, an extension may know the query by something else.
        None if !extensions.is_empty() => String::new(),
        None => return Err(invalid(ParameterError::Missing("query"))),
    };

    Ok(Request {
        operation_name: request.operation_name,
        variables,
        extensions,
        ..Request::new(query).only_queries()
    })
}

/// Receive a GraphQL request from a content type and body. A list of requests is
/// refused.
///
/// This does not see the headers of the request, so call [`check_request`]
/// first.
pub fn receive_body<'a>(
    content_type: Option<impl AsRef<str>>,
    body: impl AsyncRead + Send + 'a,
    opts: RequestOptions,
) -> BoxFuture<'a, Result<Request, ParseRequestError>> {
    let ty = BodyType::parse(content_type.as_ref().map(AsRef::as_ref));
    receive_single(ty, Box::pin(body), opts.allow_batch(false))
}

/// Receive a GraphQL request or a list of them from a content type and body.
///
/// This does not see the headers of the request, so call [`check_request`]
/// first.
pub fn receive_batch_body<'a>(
    content_type: Option<impl AsRef<str>>,
    body: impl AsyncRead + Send + 'a,
    opts: RequestOptions,
) -> BoxFuture<'a, Result<BatchRequest, ParseRequestError>> {
    let ty = BodyType::parse(content_type.as_ref().map(AsRef::as_ref));
    receive(ty, Box::pin(body), opts)
}

/// A body of any type. What reads one is compiled once, in this crate.
type BoxBody<'a> = Pin<Box<dyn AsyncRead + Send + 'a>>;

/// A [`BoxBody`] that is lent.
#[cfg(feature = "multipart")]
pub(crate) type DynBody<'a> = Pin<&'a mut (dyn AsyncRead + Send + 'a)>;

fn receive_single(
    ty: Result<BodyType, ParseRequestError>,
    body: BoxBody<'_>,
    opts: RequestOptions,
) -> BoxFuture<'_, Result<Request, ParseRequestError>> {
    let request = receive(ty, body, opts);
    Box::pin(async move { request.await?.into_single() })
}

fn receive(
    ty: Result<BodyType, ParseRequestError>,
    mut body: BoxBody<'_>,
    opts: RequestOptions,
) -> BoxFuture<'_, Result<BatchRequest, ParseRequestError>> {
    Box::pin(async move {
        match ty? {
            BodyType::Json => receive_batch_json(body.as_mut(), &opts).await,
            #[cfg(feature = "multipart")]
            BodyType::Multipart(content_type) => match content_type.get_param("boundary") {
                Some(boundary) => {
                    let boundary = boundary.as_str();
                    multipart::receive_batch_multipart(body.as_mut(), boundary, &opts).await
                }
                None => Err(crate::MultipartError::MissingBoundary.into()),
            },
            #[cfg(not(feature = "multipart"))]
            BodyType::Multipart(_) => Err(ParseRequestError::UnsupportedMultipart),
        }
    })
}

/// Receive a GraphQL request from a body as JSON. A list of requests, or a body
/// of more than 16 MiB, is refused.
pub async fn receive_json(body: impl AsyncRead) -> Result<Request, ParseRequestError> {
    let opts = RequestOptions::default().allow_batch(false);
    receive_batch_json(body, &opts).await?.into_single()
}

/// Receive a GraphQL request or a list of them from a body as JSON.
pub async fn receive_batch_json(
    body: impl AsyncRead,
    opts: &RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    // Most requests fit, so what is read is not moved as it grows.
    let mut data = Vec::with_capacity(4096);
    let max = opts.max_json_size;
    // One more tells that there is more, and nothing after it is read.
    pin!(body)
        .take(u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut data)
        .await?;
    if data.len() > max {
        return Err(ParseRequestError::PayloadTooLarge(max));
    }
    parse_batch(&data, opts)
}

pub(crate) fn parse_batch(
    data: &[u8],
    opts: &RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let invalid = |err: json::Error| match err.kind() {
        json::ErrorKind::Structure => ParseRequestError::NotARequest(Box::new(err)),
        _ => ParseRequestError::InvalidRequest(Box::new(err)),
    };
    let data = match std::str::from_utf8(data) {
        Ok(data) => data,
        // For where it is not UTF-8.
        Err(err) => {
            return Err(match json::from_slice::<crate::Value>(data) {
                Err(err) => invalid(err),
                Ok(_) => ParseRequestError::InvalidRequest(Box::new(err)),
            });
        }
    };
    let mut refusal = None;
    let visitor = BatchVisitor {
        max: opts.allow_batch.then_some(opts.max_batch_size),
        refusal: &mut refusal,
    };
    json::from_str_with(data, visitor).map_err(|err| refusal.unwrap_or_else(|| invalid(err)))
}

#[cfg(test)]
mod tests {
    use crate::hash::HashMap;

    use super::*;
    use crate::{Variables, value};

    #[cfg(not(feature = "multipart"))]
    #[tokio::test]
    async fn test_multipart_needs_its_feature() {
        let err = receive_body(
            Some("multipart/form-data; boundary=part"),
            &b"{\"query\":\"{ a }\"}"[..],
            RequestOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ParseRequestError::UnsupportedMultipart));
        assert_eq!(
            err.to_string(),
            "This server does not take uploads: it is built without the feature `multipart`"
        );
    }

    #[test]
    fn test_parse_query_string() {
        let request = parse_query_string("variables=%7B%7D&extensions=%7B%22persistedQuery%22%3A%7B%22sha256Hash%22%3A%22cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3%22%2C%22version%22%3A1%7D%7D").unwrap();
        assert!(request.queries_only);
        assert_eq!(request.query.as_str(), "");
        assert_eq!(request.variables, Variables::default());
        assert_eq!(request.extensions, {
            let mut extensions = HashMap::default();
            extensions.insert("persistedQuery".to_string(), value!({
                "sha256Hash": "cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3",
                "version": 1,
            }));
            Extensions(extensions)
        });

        let request = parse_query_string("query={a}&variables=%7B%22a%22%3A10%7D").unwrap();
        assert_eq!(request.query.as_str(), "{a}");
        assert_eq!(
            request.variables,
            Variables::from_value(value!({ "a" : 10 }))
        );
    }

    #[test]
    fn test_invalid_query_string() {
        for (input, status, message) in [
            (
                "variables={hunter2",
                400,
                "Invalid request: the parameter `variables` is invalid: ",
            ),
            (
                "query={a}&extensions=[]",
                422,
                "Invalid request: the parameter `extensions` is invalid: ",
            ),
            (
                "query={a}&query={b}",
                422,
                "Invalid request: the parameter `query` is there more than once",
            ),
            (
                "variables={}",
                422,
                "Invalid request: the parameter `query` is missing",
            ),
        ] {
            let err = parse_query_string(input).unwrap_err();
            assert_eq!(err.http_status(), status, "{input}");
            assert!(err.to_string().starts_with(message), "{err}");
            assert!(!format!("{err} {err:?}").contains("hunter2"));
        }
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn content_type_of_the_operations() {
        let receive = |content_type: &str, operations: &str| {
            let body = format!(
                "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\
                 Content-Type: {content_type}\r\n\r\n{operations}\r\n\
                 --b\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n{{}}\r\n--b--\r\n"
            );
            futures_util::future::FutureExt::now_or_never(receive_body(
                Some("multipart/form-data; boundary=b"),
                body.as_bytes(),
                RequestOptions::default(),
            ))
            .expect("the body is there in full")
        };
        let query = r#"{"query":"{a}"}"#;
        assert_eq!(receive("text/plain", query).unwrap().query, "{a}");
        for (content_type, operations) in [("multipart/mixed", query), ("text/plain", "{a}")] {
            assert!(matches!(
                receive(content_type, operations),
                Err(ParseRequestError::InvalidRequest(_))
            ));
        }
    }
}
