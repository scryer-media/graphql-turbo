// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::pin::{Pin, pin};

use bytes::Bytes;
use futures_util::{
    future::BoxFuture,
    io::{AsyncRead, AsyncReadExt},
};
use graphql_turbo_value::{
    Variables,
    json::{self, Limited, Refused},
};

#[cfg(feature = "multipart")]
use super::multipart;
use super::{
    RequestOptions,
    query_string::{self, ParameterError, decode},
    request_options::BodyType,
};
use crate::{
    BatchRequest, ParseRequestError, Request, persisted_queries::Received, request::BatchVisitor,
};

/// Parse a GraphQL request from the query string of a `GET` request.
///
/// An empty `variables`, `extensions` or `operationName` is as good as none.
///
/// Such a request can only have a query, never a mutation or a subscription. See
/// [`Request::queries_only`](Request#structfield.queries_only).
pub fn parse_query_string(input: &str) -> Result<Request, ParseRequestError> {
    let invalid = |err: ParameterError| match err {
        ParameterError::Invalid(_, json) if json.kind() != json::ErrorKind::Structure => {
            ParseRequestError::InvalidRequest(Box::new(err))
        }
        _ => ParseRequestError::NotARequest(Box::new(err)),
    };
    let parameters = query_string::Parameters::parse(input).map_err(invalid)?;
    let mut buffer = Vec::new();
    let variables = match parameters.variables {
        Some(text) => json::from_str(&decode(text, &mut buffer))
            .map_err(|err| invalid(ParameterError::Invalid("variables", err)))?,
        None => Variables::default(),
    };
    let extensions = match parameters.extensions {
        Some(text) => {
            let text = decode(text, &mut buffer);
            match Received::only_hash(&text) {
                Some(received) => received,
                None => json::from_str(&text)
                    .map_err(|err| invalid(ParameterError::Invalid("extensions", err)))?,
            }
        }
        None => Received::default(),
    };
    let query = match parameters.query {
        Some(text) => decode(text, &mut buffer).into_owned(),
        // As in JSON, an extension may know the query by something else.
        None if !extensions.is_empty() => String::new(),
        None => return Err(invalid(ParameterError::Missing("query"))),
    };

    let mut request = Request::new(query).queries_only();
    request.operation_name = parameters
        .operation_name
        .map(|text| decode(text, &mut buffer).into_owned());
    request.variables = variables;
    extensions.put_into(&mut request);
    Ok(request)
}

/// Receive a GraphQL request from a content type and body. A list of requests is
/// refused.
///
/// This does not see the headers of the request, so call [`check_request`](crate::http::check_request)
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
/// This does not see the headers of the request, so call [`check_request`](crate::http::check_request)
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

/// The JSON of a request whose body comes in pieces, for a server that has them
/// in memory.
///
/// A body that is one piece is read where it is. [`receive_batch_json`] is for a
/// body that is read from.
///
/// ```
/// use graphql_turbo::http::{JsonBody, RequestOptions};
///
/// let options = RequestOptions::default();
/// let mut body = JsonBody::default();
/// body.push(r#"{"query":"#.into(), &options)?;
/// body.push(r#""{ value }"}"#.into(), &options)?;
/// let request = body.parse(&options)?.into_single()?;
/// assert_eq!(request.query, "{ value }");
/// # Ok::<_, graphql_turbo::ParseRequestError>(())
/// ```
#[derive(Debug, Default)]
pub struct JsonBody {
    first: Bytes,
    /// All of it, once there is a second piece.
    all: Vec<u8>,
}

impl JsonBody {
    /// Takes the next piece.
    ///
    /// # Errors
    ///
    /// [`ParseRequestError::PayloadTooLarge`] if it is more than
    /// [`RequestOptions::max_json_size`] with it.
    pub fn push(&mut self, piece: Bytes, opts: &RequestOptions) -> Result<(), ParseRequestError> {
        let max = opts.max_json_size;
        if piece.len() > max.saturating_sub(self.data().len()) {
            return Err(ParseRequestError::PayloadTooLarge(max));
        }
        if self.data().is_empty() {
            self.first = piece;
        } else {
            if self.all.is_empty() {
                self.all.reserve(self.first.len() + piece.len());
                self.all.extend_from_slice(&self.first);
                self.first = Bytes::new();
            }
            self.all.extend_from_slice(&piece);
        }
        Ok(())
    }

    /// The request, or the list of them, once every piece is there.
    ///
    /// # Errors
    ///
    /// [`ParseRequestError::InvalidRequest`] if the body is not JSON,
    /// [`ParseRequestError::NotARequest`] if it is something else than a request,
    /// [`ParseRequestError::UnsupportedBatch`] or [`ParseRequestError::BatchTooLarge`]
    /// for a list that `opts` do not allow.
    pub fn parse(&self, opts: &RequestOptions) -> Result<BatchRequest, ParseRequestError> {
        parse_batch(self.data(), opts)
    }

    fn data(&self) -> &[u8] {
        if self.all.is_empty() {
            &self.first
        } else {
            &self.all
        }
    }
}

pub(crate) fn parse_batch(
    data: &[u8],
    opts: &RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let invalid = |err: json::Error| match err.kind() {
        json::ErrorKind::Structure => ParseRequestError::NotARequest(Box::new(err)),
        _ => ParseRequestError::InvalidRequest(Box::new(err)),
    };
    let data = Limited::from_slice(data, opts.max_json_values).map_err(|err| match err {
        // That it is not UTF-8 is what is wrong, however many there are.
        Refused::TooManyValues if std::str::from_utf8(data).is_err() => {
            match Limited::with_any_values(data) {
                Err(err) => invalid(err),
                Ok(_) => ParseRequestError::TooManyValues(opts.max_json_values),
            }
        }
        Refused::TooManyValues => ParseRequestError::TooManyValues(opts.max_json_values),
        Refused::Json(err) => invalid(err),
    })?;
    let mut refusal = None;
    let visitor = BatchVisitor {
        max: opts.allow_batch.then_some(opts.max_batch_size),
        refusal: &mut refusal,
    };
    data.read(visitor)
        .map_err(|err| refusal.unwrap_or_else(|| invalid(err)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value;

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
    fn a_json_body_of_any_pieces() {
        let text = r#"{"query":"{ value }"}"#;
        for size in 1..=text.len() {
            let opts = RequestOptions::default().max_json_size(text.len());
            let mut body = JsonBody::default();
            for piece in text.as_bytes().chunks(size) {
                body.push(Bytes::copy_from_slice(piece), &opts).unwrap();
                body.push(Bytes::new(), &opts).unwrap();
            }
            let request = body.parse(&opts).unwrap().into_single().unwrap();
            assert_eq!(request.query, "{ value }");

            let opts = opts.max_json_size(text.len() - 1);
            let mut body = JsonBody::default();
            let mut pieces = text.as_bytes().chunks(size);
            let err =
                pieces.find_map(|piece| body.push(Bytes::copy_from_slice(piece), &opts).err());
            assert!(matches!(err, Some(ParseRequestError::PayloadTooLarge(20))));
        }
        let opts = RequestOptions::default();
        assert!(JsonBody::default().parse(&opts).is_err());
    }

    #[test]
    fn test_parse_query_string() {
        let request = parse_query_string("variables=%7B%7D&extensions=%7B%22persistedQuery%22%3A%7B%22sha256Hash%22%3A%22cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3%22%2C%22version%22%3A1%7D%7D").unwrap();
        assert!(request.queries_only);
        assert_eq!(request.query.as_str(), "");
        assert_eq!(request.variables, Variables::default());
        #[cfg(feature = "persisted-queries")]
        {
            let hash = "cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3";
            assert_eq!(request.persisted_query, hash.parse().ok());
            assert!(request.extensions.is_empty());
        }
        #[cfg(not(feature = "persisted-queries"))]
        assert_eq!(
            request.extensions["persistedQuery"],
            value!({
                "sha256Hash": "cde5de0a350a19c59f8ddcd9646e5f260b2a7d5649ff6be8e63e9462934542c3",
                "version": 1,
            })
        );

        let request = parse_query_string("query={a}&variables=%7B%22a%22%3A10%7D").unwrap();
        assert_eq!(request.query.as_str(), "{a}");
        assert_eq!(
            request.variables,
            Variables::from_value(value!({ "a" : 10 }))
        );
    }

    /// What has no value is not there. A name can be any text but none.
    #[test]
    fn test_empty_parameters() {
        let plain = parse_query_string("query={a}").unwrap();
        for empty in [
            "variables=",
            "extensions=",
            "operationName=",
            "operation_name",
            "variables",
        ] {
            let request = parse_query_string(&format!("query={{a}}&{empty}")).unwrap();
            assert_eq!(request.query.as_str(), "{a}");
            assert_eq!(request.operation_name, None, "{empty}");
            assert_eq!(request.variables, plain.variables, "{empty}");
            assert!(request.extensions.is_empty(), "{empty}");
        }
        let request = parse_query_string("query={a}&operationName=null").unwrap();
        assert_eq!(request.operation_name.as_deref(), Some("null"));
        // Without the text or the hash of a query there is still none.
        assert!(parse_query_string("extensions=").is_err());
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
        assert!(matches!(
            receive("multipart/mixed", query),
            Err(ParseRequestError::InvalidMultipart(
                crate::MultipartError::NestedRequest
            ))
        ));
        assert!(matches!(
            receive("text/plain", "{a}"),
            Err(ParseRequestError::InvalidRequest(_))
        ));
    }
}
