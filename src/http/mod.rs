//! A helper module that supports HTTP

#[cfg(feature = "graphiql")]
mod graphiql_source;
mod multipart;
mod multipart_subscribe;
mod websocket;

use std::pin::{Pin, pin};

use futures_util::{
    future::BoxFuture,
    io::{AsyncRead, AsyncReadExt},
};
#[cfg(feature = "graphiql")]
pub use graphiql_source::{Credentials, GraphiQLSource};
use graphql_turbo_value::json;
pub use multipart::MultipartOptions;
pub use multipart_subscribe::{create_multipart_mixed_stream, is_accept_multipart_mixed};
use serde::Deserialize;
pub use websocket::{
    ALL_WEBSOCKET_PROTOCOLS, ClientMessage, DefaultOnConnInitType, DefaultOnPingType,
    Protocols as WebSocketProtocols, WebSocket, WsMessage, default_on_connection_init,
    default_on_ping,
};

use crate::{BatchRequest, ParseRequestError, Request};

/// Parse a GraphQL request from a query string.
pub fn parse_query_string(input: &str) -> Result<Request, ParseRequestError> {
    #[derive(Deserialize)]
    struct RequestSerde {
        #[serde(default)]
        pub query: String,
        pub operation_name: Option<String>,
        pub variables: Option<String>,
        pub extensions: Option<String>,
    }

    let request: RequestSerde = serde_urlencoded::from_str(input).map_err(std::io::Error::other)?;
    let variables = request
        .variables
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| std::io::Error::other(format!("invalid variables: {}", err)))?
        .unwrap_or_default();
    let extensions = request
        .extensions
        .map(|data| json::from_str(&data))
        .transpose()
        .map_err(|err| std::io::Error::other(format!("invalid extensions: {}", err)))?
        .unwrap_or_default();

    Ok(Request {
        operation_name: request.operation_name,
        variables,
        extensions,
        ..Request::new(request.query)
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
            match content_type.get_param("boundary") {
                Some(boundary) => {
                    multipart::receive_batch_multipart(body, boundary.to_string(), opts).await
                }
                None => Err(ParseRequestError::InvalidMultipart(
                    multer::Error::NoBoundary,
                )),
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

    /// The type of the part does not matter: it is JSON or it is an error.
    #[test]
    fn operations_of_any_content_type() {
        let receive = |operations: &str| {
            let body = format!(
                "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\
                 Content-Type: multipart/mixed\r\n\r\n{operations}\r\n\
                 --b\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n{{}}\r\n--b--\r\n"
            );
            futures_util::future::FutureExt::now_or_never(receive_body(
                Some("multipart/form-data; boundary=b"),
                body.as_bytes(),
                MultipartOptions::default(),
            ))
            .expect("the body is there in full")
        };
        assert_eq!(receive(r#"{"query":"{a}"}"#).unwrap().query, "{a}");
        assert!(matches!(
            receive("--c--"),
            Err(ParseRequestError::InvalidRequest(_))
        ));
    }
}
