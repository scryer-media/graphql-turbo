use std::{
    any::Any,
    borrow::Cow,
    collections::BTreeMap,
    fmt::{self, Debug, Display, Formatter},
    marker::PhantomData,
    sync::Arc,
};

use graphql_turbo_value::json;
use serde::{Deserialize, Serialize};

use crate::{InputType, Pos, Value, parser};

/// Extensions to the error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct ErrorExtensionValues(BTreeMap<String, Value>);

impl ErrorExtensionValues {
    /// Set an extension value.
    pub fn set(&mut self, name: impl AsRef<str>, value: impl Into<Value>) {
        self.0.insert(name.as_ref().to_string(), value.into());
    }

    /// Unset an extension value.
    pub fn unset(&mut self, name: impl AsRef<str>) {
        self.0.remove(name.as_ref());
    }

    /// Get an extension value.
    pub fn get(&self, name: impl AsRef<str>) -> Option<&Value> {
        self.0.get(name.as_ref())
    }

    /// Iterate over the extension values.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.0.iter()
    }
}

impl IntoIterator for ErrorExtensionValues {
    type Item = (String, Value);
    type IntoIter = std::collections::btree_map::IntoIter<String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// An error in a GraphQL server.
#[derive(Clone, Serialize, Deserialize)]
pub struct ServerError {
    /// An explanatory message of the error.
    pub message: String,
    /// The source of the error.
    #[serde(skip)]
    pub source: Option<Arc<dyn Any + Send + Sync>>,
    /// Where the error occurred.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub locations: Vec<Pos>,
    /// If the error occurred in a resolver, the path to the error.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub path: Vec<PathSegment>,
    /// Extensions to the error.
    #[serde(skip_serializing_if = "error_extensions_is_empty", default)]
    pub extensions: Option<ErrorExtensionValues>,
}

fn error_extensions_is_empty(values: &Option<ErrorExtensionValues>) -> bool {
    values.as_ref().is_none_or(|values| values.0.is_empty())
}

impl Debug for ServerError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerError")
            .field("message", &self.message)
            .field("locations", &self.locations)
            .field("path", &self.path)
            .field("extensions", &self.extensions)
            .finish()
    }
}

impl PartialEq for ServerError {
    fn eq(&self, other: &Self) -> bool {
        self.message.eq(&other.message)
            && self.locations.eq(&other.locations)
            && self.path.eq(&other.path)
            && self.extensions.eq(&other.extensions)
    }
}

impl ServerError {
    /// Writes the error as JSON, the same text as serializing it gives.
    pub(crate) fn write_json(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"{\"message\":");
        json::write_str(out, &self.message);
        if !self.locations.is_empty() {
            out.extend_from_slice(b",\"locations\":");
            json::write_list(out, &self.locations, |out, pos| {
                out.extend_from_slice(b"{\"line\":");
                json::write_int(out, pos.line);
                out.extend_from_slice(b",\"column\":");
                json::write_int(out, pos.column);
                out.push(b'}');
            });
        }
        if !self.path.is_empty() {
            out.extend_from_slice(b",\"path\":");
            json::write_list(out, &self.path, |out, segment| match segment {
                PathSegment::Field(name) => json::write_str(out, name),
                PathSegment::Index(idx) => json::write_int(out, *idx),
            });
        }
        if let Some(ErrorExtensionValues(extensions)) = &self.extensions
            && !extensions.is_empty()
        {
            out.extend_from_slice(b",\"extensions\":");
            json::write_object(out, extensions);
        }
        out.push(b'}');
    }

    /// Create a new server error with the message.
    pub fn new(message: impl Into<String>, pos: Option<Pos>) -> Self {
        Self {
            message: message.into(),
            source: None,
            locations: pos.map(|pos| vec![pos]).unwrap_or_default(),
            path: Vec::new(),
            extensions: None,
        }
    }

    /// Get the source of the error.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use std::io::ErrorKind;
    ///
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn value(&self) -> Result<i32> {
    ///         Err(Error::new_with_source(std::io::Error::other("my error")))
    ///     }
    /// }
    ///
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let err = schema
    ///     .execute("{ value }")
    ///     .await
    ///     .into_result()
    ///     .unwrap_err()
    ///     .remove(0);
    /// assert!(err.source::<std::io::Error>().is_some());
    /// # });
    /// ```
    pub fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.source.as_ref().map(|err| err.downcast_ref()).flatten()
    }

    /// Sets `extensions.code`.
    pub(crate) fn with_code(mut self, code: &str) -> Self {
        self.extensions
            .get_or_insert_with(ErrorExtensionValues::default)
            .set("code", code);
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_path(self, path: Vec<PathSegment>) -> Self {
        Self { path, ..self }
    }
}

impl Display for ServerError {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<ServerError> for Vec<ServerError> {
    fn from(single: ServerError) -> Self {
        vec![single]
    }
}

impl From<parser::Error> for ServerError {
    fn from(e: parser::Error) -> Self {
        Self {
            message: e.to_string(),
            source: None,
            locations: e.positions().collect(),
            path: Vec::new(),
            extensions: None,
        }
    }
}

/// A segment of path to a resolver.
///
/// This is like [`QueryPathSegment`](enum.QueryPathSegment.html), but owned and
/// used as a part of errors instead of during execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PathSegment {
    /// A field in an object.
    Field(String),
    /// An index in a list.
    Index(usize),
}

/// Alias for `Result<T, ServerError>`.
pub type ServerResult<T> = std::result::Result<T, ServerError>;

/// An error parsing an input value.
///
/// This type is generic over T as it uses T's type name when converting to a
/// regular error.
#[derive(Debug)]
pub struct InputValueError<T> {
    pub(crate) parts: Box<InputErrorParts>,
    phantom: PhantomData<T>,
}

/// What an [`InputValueError`] holds. Behind one pointer, because results with
/// such an error are passed along in code that is compiled for every type.
#[derive(Debug)]
pub(crate) struct InputErrorParts {
    message: String,
    extensions: Option<ErrorExtensionValues>,
}

impl InputErrorParts {
    fn new(message: String) -> Box<Self> {
        Box::new(Self {
            message,
            extensions: None,
        })
    }
}

/// Adds the type `to` to the message of an error of the type `from`. Not
/// generic, so it is compiled once rather than once per pair of types. The type
/// names are passed as functions so their bodies are not inlined into every
/// `propagate` instance either.
#[inline(never)]
fn propagated(
    mut parts: Box<InputErrorParts>,
    from: fn() -> Cow<'static, str>,
    to: fn() -> Cow<'static, str>,
) -> Box<InputErrorParts> {
    let (from, to) = (from(), to());
    if from != to {
        parts.message = format!(r#"{} (occurred while parsing "{}")"#, parts.message, to);
    }
    parts
}

impl<T> InputValueError<T> {
    pub(crate) fn from_parts(parts: Box<InputErrorParts>) -> Self {
        Self {
            parts,
            phantom: PhantomData,
        }
    }

    /// The same error for a type with the same name.
    pub(crate) fn retyped<U>(self) -> InputValueError<U> {
        InputValueError::from_parts(self.parts)
    }
}

impl<T: InputType> InputValueError<T> {
    /// The expected input type did not match the actual input type.
    #[must_use]
    pub fn expected_type(actual: Value) -> Self {
        Self::from_parts(expected_type(T::type_name, actual))
    }

    /// A custom error message.
    ///
    /// Any type that implements `Display` is automatically converted to this if
    /// you use the `?` operator.
    #[must_use]
    pub fn custom(msg: impl Display) -> Self {
        Self::from_parts(custom(T::type_name, &msg))
    }

    /// Propagate the error message to a different type.
    pub fn propagate<U: InputType>(self) -> InputValueError<U> {
        InputValueError::from_parts(propagated(self.parts, T::type_name, U::type_name))
    }

    /// Set an extension value.
    pub fn with_extension(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.parts
            .extensions
            .get_or_insert_with(ErrorExtensionValues::default)
            .set(name, value);
        self
    }

    /// Convert the error into a server error.
    pub fn into_server_error(self, pos: Pos) -> ServerError {
        input_server_error(self.parts, pos)
    }
}

// The bodies of `InputValueError`'s constructors, outside the generic impl so
// they are compiled once rather than once per input type (and per message type).

#[inline(never)]
fn expected_type(type_name: fn() -> Cow<'static, str>, actual: Value) -> Box<InputErrorParts> {
    InputErrorParts::new(format!(
        r#"Expected input type "{}", found {}."#,
        type_name(),
        actual
    ))
}

#[inline(never)]
fn custom(type_name: fn() -> Cow<'static, str>, msg: &dyn Display) -> Box<InputErrorParts> {
    InputErrorParts::new(format!(r#"Failed to parse "{}": {}"#, type_name(), msg))
}

#[inline(never)]
fn input_server_error(parts: Box<InputErrorParts>, pos: Pos) -> ServerError {
    let mut err = ServerError::new(parts.message, Some(pos));
    err.extensions = parts.extensions;
    err
}

impl<T: InputType, E: Display> From<E> for InputValueError<T> {
    fn from(error: E) -> Self {
        Self::custom(error)
    }
}

/// An error parsing a value of type `T`.
pub type InputValueResult<T> = Result<T, InputValueError<T>>;

/// An error with a message and optional extensions.
#[derive(Clone, Serialize)]
pub struct Error {
    /// The error message.
    pub message: String,
    /// The source of the error.
    #[serde(skip)]
    pub source: Option<Arc<dyn Any + Send + Sync>>,
    /// Extensions to the error.
    #[serde(skip_serializing_if = "error_extensions_is_empty")]
    pub extensions: Option<ErrorExtensionValues>,
}

impl Debug for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("message", &self.message)
            .field("extensions", &self.extensions)
            .finish()
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        self.message.eq(&other.message) && self.extensions.eq(&other.extensions)
    }
}

impl Error {
    /// Create an error from the given error message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            source: None,
            extensions: None,
        }
    }

    /// Create an error with a type that implements `Display`, and it will also
    /// set the `source` of the error to this value.
    pub fn new_with_source(source: impl Display + Send + Sync + 'static) -> Self {
        Self {
            message: source.to_string(),
            source: Some(Arc::new(source)),
            extensions: None,
        }
    }

    /// Convert the error to a server error.
    #[must_use]
    pub fn into_server_error(self, pos: Pos) -> ServerError {
        ServerError {
            message: self.message,
            source: self.source,
            locations: vec![pos],
            path: Vec::new(),
            extensions: self.extensions,
        }
    }
}

impl<T: Display + Send + Sync + 'static> From<T> for Error {
    fn from(e: T) -> Self {
        Self {
            message: e.to_string(),
            source: Some(Arc::new(e)),
            extensions: None,
        }
    }
}

/// An alias for `Result<T, Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What is wrong with a multipart body.
#[cfg(feature = "multipart")]
#[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MultipartError {
    /// The content type names no boundary.
    MissingBoundary,

    /// The boundary is empty, longer than 70 characters, ends with a space or
    /// has a control character.
    InvalidBoundary,

    /// The body ends before its last boundary.
    Incomplete,

    /// The line of a boundary goes on after it.
    InvalidDelimiter,

    /// There is more before the first part than
    /// [`max_header_size`](crate::http::MultipartOptions::max_header_size)
    /// allows.
    PreambleTooLarge,

    /// There are more parts than
    /// [`max_num_parts`](crate::http::MultipartOptions::max_num_parts) allows.
    TooManyParts,

    /// The headers of a part are larger than
    /// [`max_header_size`](crate::http::MultipartOptions::max_header_size)
    /// allows.
    HeadersTooLarge,

    /// A part has more headers than
    /// [`max_num_headers`](crate::http::MultipartOptions::max_num_headers)
    /// allows.
    TooManyHeaders,

    /// The name of a part is longer than
    /// [`max_name_length`](crate::http::MultipartOptions::max_name_length)
    /// allows.
    NameTooLong,

    /// A header of a part is malformed.
    InvalidHeader,

    /// A part has a second `Content-Disposition` or `Content-Type`.
    DuplicateHeader,

    /// The `Content-Disposition` of a part is malformed, or is not `form-data`.
    InvalidDisposition,

    /// The `map` names more files than
    /// [`max_num_map_entries`](crate::http::MultipartOptions::max_num_map_entries)
    /// allows.
    TooManyMapEntries,

    /// The `map` has more paths for a file than
    /// [`max_num_map_paths`](crate::http::MultipartOptions::max_num_map_paths)
    /// allows.
    TooManyMapPaths,
}

#[cfg(feature = "multipart")]
impl Display for MultipartError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingBoundary => "the content type has no boundary",
            Self::InvalidBoundary => "the boundary is invalid",
            Self::Incomplete => "the body ends before the last boundary",
            Self::InvalidDelimiter => "the line of a boundary is invalid",
            Self::PreambleTooLarge => "too much stands before the first part",
            Self::TooManyParts => "there are too many parts",
            Self::HeadersTooLarge => "the headers of a part are too large",
            Self::TooManyHeaders => "a part has too many headers",
            Self::NameTooLong => "the name of a part is too long",
            Self::InvalidHeader => "a header of a part is invalid",
            Self::DuplicateHeader => "a header of a part is there twice",
            Self::InvalidDisposition => "the content disposition of a part is invalid",
            Self::TooManyMapEntries => "the map names too many files",
            Self::TooManyMapPaths => "the map has too many paths for a file",
        })
    }
}

#[cfg(feature = "multipart")]
impl std::error::Error for MultipartError {}

/// An error parsing the request.
#[derive(Debug)]
#[non_exhaustive]
pub enum ParseRequestError {
    /// An IO error occurred.
    Io(std::io::Error),

    /// The request's syntax was invalid.
    InvalidRequest(Box<dyn std::error::Error + Send + Sync>),

    /// The request's files map was invalid.
    InvalidFilesMap(Box<dyn std::error::Error + Send + Sync>),

    /// The request's multipart data was invalid.
    #[cfg(feature = "multipart")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
    InvalidMultipart(MultipartError),

    /// Missing "operators" part for multipart request.
    MissingOperatorsPart,

    /// Missing "map" part for multipart request.
    MissingMapPart,

    /// It's not an upload operation
    NotUpload,

    /// Files were missing the request.
    MissingFiles,

    /// The request's payload is too large, and this server rejected it.
    PayloadTooLarge,

    /// The request is a batch request, but the server does not support batch
    /// requests.
    UnsupportedBatch,

    /// The list of requests is longer than
    /// [`RequestOptions::max_batch_size`](crate::http::RequestOptions::max_batch_size).
    BatchTooLarge,

    /// The request is a multipart request, but the `multipart` feature is off.
    UnsupportedMultipart,

    /// The body has no content type, or not one of a GraphQL request.
    UnsupportedContentType,

    /// The HTTP method is neither `GET` nor `POST`.
    UnsupportedMethod,

    /// Any web page could have made a browser send this request, and none of
    /// the [`RequestOptions::preflight_headers`](crate::http::RequestOptions::preflight_headers)
    /// shows that it was not so.
    MissingPreflightHeader,
}

impl ParseRequestError {
    /// The status of the HTTP response to a request that is refused with this
    /// error.
    ///
    /// The response with the status 405 also needs the header `Allow` with
    /// [`ParseRequestError::ALLOWED_METHODS`].
    #[must_use]
    pub fn http_status(&self) -> http::StatusCode {
        match self {
            Self::PayloadTooLarge => http::StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedMultipart | Self::UnsupportedContentType => {
                http::StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            Self::UnsupportedMethod => http::StatusCode::METHOD_NOT_ALLOWED,
            Self::Io(_)
            | Self::InvalidRequest(_)
            | Self::InvalidFilesMap(_)
            | Self::MissingOperatorsPart
            | Self::MissingMapPart
            | Self::NotUpload
            | Self::MissingFiles
            | Self::UnsupportedBatch
            | Self::BatchTooLarge
            | Self::MissingPreflightHeader => http::StatusCode::BAD_REQUEST,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(_) => http::StatusCode::BAD_REQUEST,
        }
    }

    /// The value of the header `Allow` for [`ParseRequestError::UnsupportedMethod`].
    pub const ALLOWED_METHODS: &str = "GET, POST";
}

impl Display for ParseRequestError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(err) => return Display::fmt(err, f),
            Self::InvalidRequest(err) => return write!(f, "Invalid request: {err}"),
            Self::InvalidFilesMap(err) => return write!(f, "Invalid files map: {err}"),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => return write!(f, "Invalid multipart data: {err}"),
            Self::MissingOperatorsPart => "Missing \"operators\" part",
            Self::MissingMapPart => "Missing \"map\" part",
            Self::NotUpload => "It's not an upload operation",
            Self::MissingFiles => "Missing files",
            Self::PayloadTooLarge => "Payload too large",
            Self::UnsupportedBatch => "Batch requests are not supported",
            Self::BatchTooLarge => "Too many requests in one batch",
            Self::UnsupportedMultipart => "Multipart requests are not supported",
            Self::UnsupportedContentType => {
                "The content type has to be one of a GraphQL request, such as application/json"
            }
            Self::UnsupportedMethod => "GraphQL only supports GET and POST requests",
            Self::MissingPreflightHeader => {
                "This request could come from any web page. Send a header that needs a CORS \
                 preflight request, such as x-graphql-turbo-preflight or the one this server is \
                 set up with"
            }
        })
    }
}

impl std::error::Error for ParseRequestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ParseRequestError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

#[cfg(feature = "multipart")]
impl From<MultipartError> for ParseRequestError {
    fn from(err: MultipartError) -> Self {
        Self::InvalidMultipart(err)
    }
}

/// An error which can be extended into a `Error`.
pub trait ErrorExtensions: Sized {
    /// Convert the error to a `Error`.
    fn extend(&self) -> Error;

    /// Add extensions to the error, using a callback to make the extensions.
    fn extend_with<C>(self, cb: C) -> Error
    where
        C: FnOnce(&Self, &mut ErrorExtensionValues),
    {
        let mut new_extensions = Default::default();
        cb(&self, &mut new_extensions);

        let Error {
            message,
            source,
            extensions,
        } = self.extend();

        let mut extensions = extensions.unwrap_or_default();
        extensions.0.extend(new_extensions.0);

        Error {
            message,
            source,
            extensions: Some(extensions),
        }
    }
}

impl ErrorExtensions for Error {
    fn extend(&self) -> Error {
        self.clone()
    }
}

// implementing for &E instead of E gives the user the possibility to implement
// for E which does not conflict with this implementation acting as a fallback.
impl<E: Display> ErrorExtensions for &E {
    fn extend(&self) -> Error {
        Error {
            message: self.to_string(),
            source: None,
            extensions: None,
        }
    }
}

/// Extend a `Result`'s error value with
/// [`ErrorExtensions`](trait.ErrorExtensions.html).
pub trait ResultExt<T, E>: Sized {
    /// Extend the error value of the result with the callback.
    fn extend_err<C>(self, cb: C) -> Result<T>
    where
        C: FnOnce(&E, &mut ErrorExtensionValues);

    /// Extend the result to a `Result`.
    fn extend(self) -> Result<T>;
}

// This is implemented on E and not &E which means it cannot be used on foreign
// types. (see example).
impl<T, E> ResultExt<T, E> for std::result::Result<T, E>
where
    E: ErrorExtensions + Send + Sync + 'static,
{
    fn extend_err<C>(self, cb: C) -> Result<T>
    where
        C: FnOnce(&E, &mut ErrorExtensionValues),
    {
        match self {
            Err(err) => Err(err.extend_with(|e, ee| cb(e, ee))),
            Ok(value) => Ok(value),
        }
    }

    fn extend(self) -> Result<T> {
        match self {
            Err(err) => Err(err.extend()),
            Ok(value) => Ok(value),
        }
    }
}
