//! A helper module that supports HTTP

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
mod websocket;

use std::pin::{Pin, pin};

use futures_util::{
    future::BoxFuture,
    io::{AsyncRead, AsyncReadExt},
};
#[cfg(feature = "graphiql")]
pub use graphiql_source::{Credentials, GraphiQLSource};
use graphql_turbo_value::json;
pub use multipart_options::MultipartOptions;
pub use multipart_subscribe::{create_multipart_mixed_stream, is_accept_multipart_mixed};
use query_string::ParameterError;
pub use websocket::{
    ALL_WEBSOCKET_PROTOCOLS, ClientMessage, DefaultOnConnInitType, DefaultOnPingType,
    Protocols as WebSocketProtocols, WebSocket, WsMessage, default_on_connection_init,
    default_on_ping,
};

use crate::{BatchRequest, ParseRequestError, Request};

/// Parse a GraphQL request from a query string.
pub fn parse_query_string(input: &str) -> Result<Request, ParseRequestError> {
    let invalid = |err| ParseRequestError::InvalidRequest(Box::new(err));
    let request = query_string::Parameters::parse(input).map_err(invalid)?;
    let variables = request
        .variables
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| invalid(ParameterError::Invalid("variables", err)))?
        .unwrap_or_default();
    let extensions = request
        .extensions
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| invalid(ParameterError::Invalid("extensions", err)))?
        .unwrap_or_default();

    Ok(Request {
        operation_name: request.operation_name,
        variables,
        extensions,
        ..Request::new(request.query.unwrap_or_default())
    })
}

/// Receive a GraphQL request from a content type and body.
pub async fn receive_body(
    content_type: Option<impl AsRef<str>>,
    body: impl AsyncRead + Send,
    opts: MultipartOptions,
) -> Result<Request, ParseRequestError> {
    receive_batch_body(content_type, body, opts)
        .await?
        .into_single()
}

/// Receive a GraphQL request from a content type and body.
pub async fn receive_batch_body(
    content_type: Option<impl AsRef<str>>,
    body: impl AsyncRead + Send,
    opts: MultipartOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let body = pin!(body);
    receive(content_type.as_ref().map(AsRef::as_ref), body, opts).await
}

/// A body of any type. What reads one is compiled once, in this crate.
pub(crate) type DynBody<'a> = Pin<&'a mut (dyn AsyncRead + Send + 'a)>;

fn receive<'a>(
    content_type: Option<&'a str>,
    body: DynBody<'a>,
    opts: MultipartOptions,
) -> BoxFuture<'a, Result<BatchRequest, ParseRequestError>> {
    Box::pin(async move {
        // if no content-type header is set, we default to json
        let content_type: mime::Mime = content_type
            .unwrap_or("application/graphql-response+json")
            .parse()?;

        // try to use multipart
        if content_type.type_() == mime::MULTIPART {
            #[cfg(not(feature = "multipart"))]
            {
                let _ = opts;
                Err(ParseRequestError::UnsupportedMultipart)
            }
            #[cfg(feature = "multipart")]
            match content_type.get_param("boundary") {
                Some(boundary) => {
                    multipart::receive_batch_multipart(body, boundary.as_str(), opts).await
                }
                None => Err(crate::MultipartError::MissingBoundary.into()),
            }
        } else {
            // application/json (currently)
            receive_batch_json(body).await
        }
    })
}

/// Receive a GraphQL request from a body as JSON.
pub async fn receive_json(body: impl AsyncRead) -> Result<Request, ParseRequestError> {
    receive_batch_json(body).await?.into_single()
}

/// Receive a GraphQL batch request from a body as JSON.
pub async fn receive_batch_json(body: impl AsyncRead) -> Result<BatchRequest, ParseRequestError> {
    let mut data = Vec::new();
    pin!(body)
        .read_to_end(&mut data)
        .await
        .map_err(ParseRequestError::Io)?;
    parse_batch(&data)
}

pub(crate) fn parse_batch(data: &[u8]) -> Result<BatchRequest, ParseRequestError> {
    json::from_slice(data).map_err(|e| ParseRequestError::InvalidRequest(Box::new(e)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use graphql_turbo_value::Extensions;

    use super::*;
    use crate::{Variables, value};

    #[cfg(not(feature = "multipart"))]
    #[tokio::test]
    async fn test_multipart_needs_its_feature() {
        for content_type in ["multipart/form-data; boundary=part", "multipart/mixed"] {
            let err = receive_body(
                Some(content_type),
                &b"{\"query\":\"{ a }\"}"[..],
                MultipartOptions::default(),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ParseRequestError::UnsupportedMultipart));
            assert_eq!(err.to_string(), "Multipart requests are not supported");
        }
    }

    #[test]
    fn test_parse_query_string() {
        let request = parse_query_string("variables=%7B%7D&extensions=%7B%22persistedQuery%22%3A%7B%22sha256Hash%22%3A%22cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3%22%2C%22version%22%3A1%7D%7D").unwrap();
        assert_eq!(request.query.as_str(), "");
        assert_eq!(request.variables, Variables::default());
        assert_eq!(request.extensions, {
            let mut extensions = HashMap::new();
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
        for (input, message) in [
            (
                "variables={hunter2",
                "Invalid request: the parameter `variables` is invalid: ",
            ),
            (
                "query={a}&extensions=[]",
                "Invalid request: the parameter `extensions` is invalid: ",
            ),
            (
                "query={a}&query={b}",
                "Invalid request: the parameter `query` is there more than once",
            ),
        ] {
            let err = parse_query_string(input).unwrap_err();
            assert!(matches!(err, ParseRequestError::InvalidRequest(_)));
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
                MultipartOptions::default(),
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
