use std::collections::BTreeMap;

use graphql_turbo_value::{JsonPieces, json};
use serde::{Deserialize, Serialize};

use crate::{CacheControl, Result, ServerError, Value};

/// Query response
#[non_exhaustive]
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Response {
    /// Errors
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub errors: Vec<ServerError>,

    /// Data of query result
    #[serde(default)]
    pub data: Value,

    /// Extensions result
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub extensions: BTreeMap<String, Value>,

    /// Cache control value
    #[serde(skip)]
    pub cache_control: CacheControl,

    /// HTTP headers
    #[serde(skip)]
    pub http_headers: http::HeaderMap,
}

impl Response {
    /// Create a new successful response with the data.
    #[must_use]
    pub fn new(data: impl Into<Value>) -> Self {
        Self {
            data: data.into(),
            ..Default::default()
        }
    }

    /// Create a response from some errors.
    #[must_use]
    pub fn from_errors(errors: Vec<ServerError>) -> Self {
        Self {
            errors,
            ..Default::default()
        }
    }

    /// Set the extension result of the response.
    #[must_use]
    pub fn extension(mut self, name: impl Into<String>, value: Value) -> Self {
        self.extensions.insert(name.into(), value);
        self
    }

    /// Set the http headers of the response.
    #[must_use]
    pub fn http_headers(self, http_headers: http::HeaderMap) -> Self {
        Self {
            http_headers,
            ..self
        }
    }

    /// Set the cache control of the response.
    #[must_use]
    pub fn cache_control(self, cache_control: CacheControl) -> Self {
        Self {
            cache_control,
            ..self
        }
    }

    /// The response as JSON.
    ///
    /// The same text as serializing it gives, but faster: what the resolvers
    /// wrote is copied as it is.
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.data.json_size_hint() + 64);
        self.append_json(&mut out);
        out
    }

    /// Writes the response after what `out` has already.
    pub(crate) fn append_json(&self, out: &mut Vec<u8>) {
        self.start_json(out);
        self.data.write_json(out);
        self.end_json(out);
    }

    /// The response as JSON, the same text as [`Response::to_json`] gives. When
    /// the answer is long, this does not copy it.
    #[must_use]
    pub fn into_json_text(mut self) -> Vec<u8> {
        let (mut before, mut after) = (Vec::with_capacity(64), Vec::new());
        self.start_json(&mut before);
        self.end_json(&mut after);
        std::mem::take(&mut self.data).into_json_between(before, &after)
    }

    /// Writes the response as JSON, the same text as [`Response::to_json`]
    /// gives, without putting all of it in memory first. For a compressor,
    /// which only needs to read it once.
    ///
    /// # Errors
    ///
    /// When `out` returns one.
    pub fn write_json(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        let mut pieces = JsonPieces::new(out);
        self.write_pieces(&mut pieces);
        pieces.finish()
    }

    fn write_pieces(&self, pieces: &mut JsonPieces<'_>) {
        let mut around = Vec::new();
        self.start_json(&mut around);
        pieces.raw(&around);
        pieces.value(&self.data);
        around.clear();
        self.end_json(&mut around);
        pieces.raw(&around);
    }

    /// About how long the JSON is, without writing it. Never much longer than
    /// it is.
    #[must_use]
    pub fn json_size_hint(&self) -> usize {
        self.data.json_size_hint()
    }

    /// Writes what comes before the data.
    fn start_json(&self, out: &mut Vec<u8>) {
        out.push(b'{');
        if !self.errors.is_empty() {
            out.extend_from_slice(b"\"errors\":");
            json::write_list(out, &self.errors, |out, error| error.write_json(out));
            out.push(b',');
        }
        out.extend_from_slice(b"\"data\":");
    }

    /// Writes what comes after the data.
    fn end_json(&self, out: &mut Vec<u8>) {
        if !self.extensions.is_empty() {
            out.extend_from_slice(b",\"extensions\":");
            json::write_object(out, &self.extensions);
        }
        out.push(b'}');
    }

    /// Returns `true` if the response is ok.
    #[inline]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns `true` if the response is error.
    #[inline]
    pub fn is_err(&self) -> bool {
        !self.is_ok()
    }

    /// Extract the error from the response. Only if the `error` field is empty
    /// will this return `Ok`.
    #[inline]
    pub fn into_result(self) -> Result<Self, Vec<ServerError>> {
        if self.is_err() {
            Err(self.errors)
        } else {
            Ok(self)
        }
    }
}

/// Response for batchable queries
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum BatchResponse {
    /// Response for single queries
    Single(Response),

    /// Response for batch queries
    Batch(Vec<Response>),
}

impl BatchResponse {
    /// The response as JSON. See [`Response::to_json`].
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        match self {
            BatchResponse::Single(response) => response.to_json(),
            BatchResponse::Batch(responses) => {
                let mut out = Vec::with_capacity(self.json_size_hint() + 64 * responses.len());
                json::write_list(&mut out, responses, |out, response| {
                    response.append_json(out);
                });
                out
            }
        }
    }

    /// The response as JSON, without copying a long one. See
    /// [`Response::into_json_text`].
    #[must_use]
    pub fn into_json_text(self) -> Vec<u8> {
        match self {
            BatchResponse::Single(response) => response.into_json_text(),
            batch @ BatchResponse::Batch(_) => batch.to_json(),
        }
    }

    /// Writes the response as JSON. See [`Response::write_json`].
    ///
    /// # Errors
    ///
    /// When `out` returns one.
    pub fn write_json(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        let mut pieces = JsonPieces::new(out);
        match self {
            BatchResponse::Single(response) => response.write_pieces(&mut pieces),
            BatchResponse::Batch(responses) => {
                pieces.raw(b"[");
                for (idx, response) in responses.iter().enumerate() {
                    if idx > 0 {
                        pieces.raw(b",");
                    }
                    response.write_pieces(&mut pieces);
                }
                pieces.raw(b"]");
            }
        }
        pieces.finish()
    }

    /// About how long the JSON is. See [`Response::json_size_hint`].
    #[must_use]
    pub fn json_size_hint(&self) -> usize {
        match self {
            BatchResponse::Single(response) => response.json_size_hint(),
            BatchResponse::Batch(responses) => responses.iter().map(Response::json_size_hint).sum(),
        }
    }

    /// Gets cache control value
    pub fn cache_control(&self) -> CacheControl {
        match self {
            BatchResponse::Single(resp) => resp.cache_control,
            BatchResponse::Batch(resp) => resp.iter().fold(CacheControl::default(), |acc, item| {
                acc.merge(&item.cache_control)
            }),
        }
    }

    /// Returns `true` if all responses are ok.
    pub fn is_ok(&self) -> bool {
        match self {
            BatchResponse::Single(resp) => resp.is_ok(),
            BatchResponse::Batch(resp) => resp.iter().all(Response::is_ok),
        }
    }

    /// Returns HTTP headers map.
    pub fn http_headers(&self) -> http::HeaderMap {
        match self {
            BatchResponse::Single(resp) => resp.http_headers.clone(),
            BatchResponse::Batch(resp) => {
                resp.iter().fold(http::HeaderMap::new(), |mut acc, resp| {
                    acc.extend(resp.http_headers.clone());
                    acc
                })
            }
        }
    }

    /// Returns HTTP headers iterator.
    pub fn http_headers_iter(&self) -> impl Iterator<Item = (http::HeaderName, http::HeaderValue)> + use<> {
        let headers = self.http_headers();

        let mut current_name = None;
        headers.into_iter().filter_map(move |(name, value)| {
            if let Some(name) = name {
                current_name = Some(name);
            }
            current_name
                .clone()
                .map(|current_name| (current_name, value))
        })
    }
}

impl From<Response> for BatchResponse {
    fn from(response: Response) -> Self {
        Self::Single(response)
    }
}

impl From<Vec<Response>> for BatchResponse {
    fn from(responses: Vec<Response>) -> Self {
        Self::Batch(responses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorExtensionValues, PathSegment, Pos};

    #[test]
    fn test_batch_response_single() {
        let resp = BatchResponse::Single(Response::new(Value::Boolean(true)));
        assert_eq!(serde_json::to_string(&resp).unwrap(), r#"{"data":true}"#);
    }

    #[test]
    fn test_batch_response_batch() {
        let resp = BatchResponse::Batch(vec![
            Response::new(Value::Boolean(true)),
            Response::new(Value::String("1".to_string())),
        ]);
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"[{"data":true},{"data":"1"}]"#
        );
    }

    #[test]
    fn test_to_json_is_what_serializing_gives() {
        let mut full = Response::new(crate::value!({"a": [1, 2.5, null, "x\"y"]}))
            .extension("cost", Value::from(3))
            .extension("a \"name\"", Value::Null);
        full.errors.push(ServerError::new("Test error", None));
        let mut error = ServerError::new("a \"message\"", Some(Pos { line: 1, column: 2 }));
        error.locations.push(Pos {
            line: 30,
            column: 4,
        });
        error.path = vec![
            PathSegment::Field("list".to_string()),
            PathSegment::Index(5),
        ];
        let mut extensions = ErrorExtensionValues::default();
        extensions.set("code", "BAD\n");
        extensions.set("a \"name\"", crate::value!({"b": [1.5, -1, null]}));
        extensions.set("bytes", Value::Binary(vec![0, 255].into()));
        error.extensions = Some(extensions);
        full.errors.push(error);
        let mut error = ServerError::new("", None);
        error.extensions = Some(ErrorExtensionValues::default());
        full.errors.push(error);
        let plain = Response::new(Value::Boolean(true));

        for response in [&full, &plain] {
            assert_eq!(
                String::from_utf8(response.to_json()).unwrap(),
                serde_json::to_string(response).unwrap()
            );
        }
        let batch = BatchResponse::Batch(vec![full, plain]);
        assert_eq!(
            String::from_utf8(batch.to_json()).unwrap(),
            serde_json::to_string(&batch).unwrap()
        );
    }

    #[test]
    fn test_response_errors_serialized_before_data() {
        let mut resp = Response::new(Value::Boolean(true));
        resp.errors.push(ServerError::new("Test error", None));

        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"errors":[{"message":"Test error"}],"data":true}"#
        );
    }
}
