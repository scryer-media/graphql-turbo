// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Why a request over HTTP is refused before it is executed.

use std::fmt::{self, Display, Formatter};

use graphql_turbo_value::json;

use crate::{ErrorCode, Response, ServerError, http::ResponseFormat};

/// What is wrong with a multipart body. Those about a limit have the limit.
#[cfg(feature = "multipart")]
#[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
#[derive(Debug, Clone, PartialEq, Eq)]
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
    PreambleTooLarge(usize),

    /// There are more parts than
    /// [`max_num_parts`](crate::http::MultipartOptions::max_num_parts) allows.
    TooManyParts(usize),

    /// The headers of a part are larger than
    /// [`max_header_size`](crate::http::MultipartOptions::max_header_size)
    /// allows.
    HeadersTooLarge(usize),

    /// A part has more headers than
    /// [`max_num_headers`](crate::http::MultipartOptions::max_num_headers)
    /// allows.
    TooManyHeaders(usize),

    /// The name of a part is longer than
    /// [`max_name_length`](crate::http::MultipartOptions::max_name_length)
    /// allows.
    NameTooLong(usize),

    /// A header of a part is malformed.
    InvalidHeader,

    /// A part has a second `Content-Disposition`, `Content-Type` or
    /// `Content-Transfer-Encoding`.
    DuplicateHeader,

    /// The `Content-Disposition` of a part is malformed, or is not `form-data`.
    InvalidDisposition,

    /// A part has a `Content-Transfer-Encoding` that is not `binary`, `8bit` or
    /// `7bit`. The name of the part is in here, if it has one.
    ///
    /// [RFC 7578](https://www.rfc-editor.org/rfc/rfc7578#section-4.7) deprecates the
    /// header for forms, and what it stands for is not decoded here.
    UnsupportedTransferEncoding(Option<String>),

    /// The `map` names more files than
    /// [`max_num_map_entries`](crate::http::MultipartOptions::max_num_map_entries)
    /// allows.
    TooManyMapEntries(usize),

    /// The `map` has more paths for a file than
    /// [`max_num_map_paths`](crate::http::MultipartOptions::max_num_map_paths)
    /// allows.
    TooManyMapPaths(usize),

    /// There is a second `operations`, a second `map` or a second file with the same
    /// name. The name of the part is in here.
    DuplicatePart(String),

    /// The `map` names the same file twice. The name of its part is in here.
    DuplicateMapEntry(String),

    /// There is a file that the `map` does not name. The name of its part is in
    /// here, if it has one.
    UnmappedFile(Option<String>),

    /// The `map` has a path that leads to no variable of the request.
    UnknownMapPath {
        /// The name of the part of the file.
        part: String,
        /// The path as it is in the `map`.
        path: String,
    },
}

#[cfg(feature = "multipart")]
impl Display for MultipartError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingBoundary => "the content type has no boundary",
            Self::InvalidBoundary => "the boundary is invalid",
            Self::Incomplete => "the body ends before the last boundary",
            Self::InvalidDelimiter => "the line of a boundary is invalid",
            Self::PreambleTooLarge(_) => "too much stands before the first part",
            Self::TooManyParts(_) => "there are too many parts",
            Self::HeadersTooLarge(_) => "the headers of a part are too large",
            Self::TooManyHeaders(_) => "a part has too many headers",
            Self::NameTooLong(_) => "the name of a part is too long",
            Self::InvalidHeader => "a header of a part is invalid",
            Self::DuplicateHeader => "a header of a part is there twice",
            Self::InvalidDisposition => "the content disposition of a part is invalid",
            Self::UnsupportedTransferEncoding(_) => {
                "a part has a content transfer encoding, which is not supported"
            }
            Self::TooManyMapEntries(_) => "the map names too many files",
            Self::TooManyMapPaths(_) => "the map has too many paths for a file",
            Self::DuplicatePart(_) => "a part is there twice",
            Self::DuplicateMapEntry(_) => "the map names a file twice",
            Self::UnmappedFile(_) => "the map does not name a file that is there",
            Self::UnknownMapPath { .. } => "the map has a path that leads to no variable",
        })
    }
}

#[cfg(feature = "multipart")]
impl std::error::Error for MultipartError {}

#[cfg(feature = "multipart")]
impl MultipartError {
    /// The limit that the body is past.
    #[must_use]
    pub fn limit(&self) -> Option<usize> {
        match self {
            Self::PreambleTooLarge(limit)
            | Self::TooManyParts(limit)
            | Self::HeadersTooLarge(limit)
            | Self::TooManyHeaders(limit)
            | Self::NameTooLong(limit)
            | Self::TooManyMapEntries(limit)
            | Self::TooManyMapPaths(limit) => Some(*limit),
            Self::MissingBoundary
            | Self::InvalidBoundary
            | Self::Incomplete
            | Self::InvalidDelimiter
            | Self::InvalidHeader
            | Self::DuplicateHeader
            | Self::InvalidDisposition
            | Self::UnsupportedTransferEncoding(_)
            | Self::DuplicatePart(_)
            | Self::DuplicateMapEntry(_)
            | Self::UnmappedFile(_)
            | Self::UnknownMapPath { .. } => None,
        }
    }

    /// The name of the part that is refused.
    #[must_use]
    pub fn part(&self) -> Option<&str> {
        match self {
            Self::UnsupportedTransferEncoding(name) | Self::UnmappedFile(name) => name.as_deref(),
            Self::DuplicatePart(name)
            | Self::DuplicateMapEntry(name)
            | Self::UnknownMapPath { part: name, .. } => Some(name),
            _ => None,
        }
    }
}

/// An error parsing the request.
#[derive(Debug)]
#[non_exhaustive]
pub enum ParseRequestError {
    /// An IO error occurred.
    Io(std::io::Error),

    /// The request's syntax was invalid.
    InvalidRequest(Box<dyn std::error::Error + Send + Sync>),

    /// The syntax is right, but it is not a GraphQL request: for example it has no
    /// `query`, or the `query` is not a string.
    NotARequest(Box<dyn std::error::Error + Send + Sync>),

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

    /// The `map` names a file that the request does not have. The name of its part
    /// is in here.
    MissingFile(String),

    /// The files of the request could not be written to the temporary file for them.
    /// The server is at fault. The response does not say what happened, which is
    /// for its operator: it is the source of this error.
    #[cfg(feature = "tempfile")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tempfile")))]
    UploadStorage(std::io::Error),

    /// The JSON of the request is larger than
    /// [`RequestOptions::max_json_size`](crate::http::RequestOptions::max_json_size),
    /// a file is larger than
    /// [`MultipartOptions::max_file_size`](crate::http::MultipartOptions::max_file_size),
    /// or the files are larger together than
    /// [`MultipartOptions::max_upload_size`](crate::http::MultipartOptions::max_upload_size)
    /// or, where they are kept in memory, than
    /// [`MultipartOptions::max_upload_memory`](crate::http::MultipartOptions::max_upload_memory).
    /// The limit is in here.
    PayloadTooLarge(usize),

    /// The JSON of the request has more values than
    /// [`RequestOptions::max_json_values`](crate::http::RequestOptions::max_json_values),
    /// which is in here.
    TooManyValues(usize),

    /// The body is larger than a limit that something in front of this library
    /// has. It sends this in the [`io::Error`](std::io::Error) of the body.
    BodyTooLarge,

    /// The body is not encoded the way its headers say. What decodes it sends this
    /// in the [`io::Error`](std::io::Error) of the body.
    InvalidBodyEncoding,

    /// There are more files than
    /// [`MultipartOptions::max_num_files`](crate::http::MultipartOptions::max_num_files),
    /// which is in here.
    TooManyFiles(usize),

    /// The request is a batch request, but the server does not support batch
    /// requests.
    UnsupportedBatch,

    /// The list of requests is longer than
    /// [`RequestOptions::max_batch_size`](crate::http::RequestOptions::max_batch_size),
    /// which is in here.
    BatchTooLarge(usize),

    /// The request is a multipart request, but the `multipart` feature is off.
    UnsupportedMultipart,

    /// The body has no content type, or not one of a GraphQL request.
    UnsupportedContentType,

    /// The body has a `Content-Encoding`, so it is compressed, and nothing in front
    /// of this library decoded it.
    UnsupportedContentEncoding,

    /// The HTTP method is neither `GET` nor `POST`.
    UnsupportedMethod,

    /// Any web page could have made a browser send this request, and none of
    /// the [`RequestOptions::preflight_headers`](crate::http::RequestOptions#structfield.preflight_headers)
    /// shows that it was not so.
    MissingPreflightHeader,

    /// The header `Accept` allows none of the content types that a GraphQL
    /// response has.
    NotAcceptable,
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
            Self::PayloadTooLarge(_)
            | Self::TooManyValues(_)
            | Self::BodyTooLarge
            | Self::TooManyFiles(_) => http::StatusCode::PAYLOAD_TOO_LARGE,
            Self::NotAcceptable => http::StatusCode::NOT_ACCEPTABLE,
            Self::UnsupportedMultipart
            | Self::UnsupportedContentType
            | Self::UnsupportedContentEncoding => http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::UnsupportedMethod => http::StatusCode::METHOD_NOT_ALLOWED,
            // These could be read, but are nothing that the server takes.
            Self::NotARequest(_) | Self::UnsupportedBatch | Self::BatchTooLarge(_) => {
                http::StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::Io(_)
            | Self::InvalidBodyEncoding
            | Self::InvalidRequest(_)
            | Self::InvalidFilesMap(_)
            | Self::MissingOperatorsPart
            | Self::MissingMapPart
            | Self::NotUpload
            | Self::MissingFile(_)
            | Self::MissingPreflightHeader => http::StatusCode::BAD_REQUEST,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(_) => http::StatusCode::BAD_REQUEST,
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => http::StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The code of this error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Io(_) | Self::InvalidRequest(_) | Self::NotARequest(_) => ErrorCode::BadRequest,
            Self::InvalidFilesMap(_)
            | Self::MissingOperatorsPart
            | Self::MissingMapPart
            | Self::NotUpload => ErrorCode::UploadMalformed,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(MultipartError::UnsupportedTransferEncoding(_)) => {
                ErrorCode::UploadEncodingNotSupported
            }
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(
                MultipartError::DuplicatePart(_) | MultipartError::DuplicateMapEntry(_),
            ) => ErrorCode::UploadDuplicatePart,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(MultipartError::UnmappedFile(_)) => {
                ErrorCode::UploadUnmappedFile
            }
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => match err.limit() {
                Some(_) => ErrorCode::UploadLimitExceeded,
                None => ErrorCode::UploadMalformed,
            },
            Self::MissingFile(_) => ErrorCode::UploadMissingFile,
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => ErrorCode::UploadStorageFailed,
            Self::InvalidBodyEncoding => ErrorCode::InvalidBodyEncoding,
            Self::PayloadTooLarge(_) | Self::BodyTooLarge => ErrorCode::PayloadTooLarge,
            Self::TooManyValues(_) => ErrorCode::TooManyInputValues,
            Self::TooManyFiles(_) => ErrorCode::UploadLimitExceeded,
            Self::UnsupportedBatch => ErrorCode::BatchNotSupported,
            Self::BatchTooLarge(_) => ErrorCode::BatchTooLarge,
            Self::UnsupportedMultipart | Self::UnsupportedContentType => {
                ErrorCode::UnsupportedMediaType
            }
            Self::UnsupportedContentEncoding => ErrorCode::UnsupportedContentEncoding,
            Self::UnsupportedMethod => ErrorCode::MethodNotAllowed,
            Self::MissingPreflightHeader => ErrorCode::PreflightRequired,
            Self::NotAcceptable => ErrorCode::NotAcceptable,
        }
    }

    /// The limit that the request is past.
    fn limit(&self) -> Option<usize> {
        match self {
            Self::PayloadTooLarge(limit)
            | Self::TooManyValues(limit)
            | Self::TooManyFiles(limit)
            | Self::BatchTooLarge(limit) => Some(*limit),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => err.limit(),
            _ => None,
        }
    }

    /// The name of the part of a multipart request that is refused.
    fn part(&self) -> Option<&str> {
        match self {
            Self::MissingFile(name) => Some(name),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => err.part(),
            _ => None,
        }
    }

    /// Where the JSON of the request is wrong, if that is known.
    fn json_error(&self) -> Option<&json::Error> {
        let (Self::InvalidRequest(err) | Self::InvalidFilesMap(err)) = self else {
            return None;
        };
        let mut err: &(dyn std::error::Error + 'static) = &**err;
        loop {
            match err.downcast_ref::<json::Error>() {
                // The place is not known where the JSON itself is right.
                Some(err) => {
                    let known = err.line() > 0 && err.kind() != json::ErrorKind::Structure;
                    return known.then_some(err);
                }
                None => err = err.source()?,
            }
        }
    }

    /// The response to the request that is refused with this error. It has the
    /// [`code`](ParseRequestError::code), the
    /// [`http_status`](ParseRequestError::http_status) and the header `Allow`
    /// or `Accept-Encoding` where that is needed. What the client has to know is in
    /// the extensions of the error: the `limit` it is past, the `line` and `column`
    /// where its JSON is wrong, or the `part` that it refuses.
    #[must_use]
    pub fn to_response(&self, format: ResponseFormat) -> Response {
        let mut err = ServerError::coded(self.code(), self.to_string(), None);
        if let Some(limit) = self.limit() {
            err = err.with_extension("limit", limit);
        }
        if let Some(json) = self.json_error() {
            err = err
                .with_extension("line", json.line())
                .with_extension("column", json.column());
        }
        if let Some(part) = self.part() {
            err = err.with_extension("part", crate::echo(&part).to_string());
        }
        let mut response = Response::refused_with(self.http_status(), err).format(format);
        let header = match self {
            Self::UnsupportedMethod => Some((http::header::ALLOW, Self::ALLOWED_METHODS)),
            Self::UnsupportedContentEncoding => Some((http::header::ACCEPT_ENCODING, "identity")),
            _ => None,
        };
        if let Some((name, value)) = header {
            response
                .http_headers
                .insert(name, http::HeaderValue::from_static(value));
        }
        response
    }

    /// The value of the header `Allow` for [`ParseRequestError::UnsupportedMethod`].
    pub const ALLOWED_METHODS: &str = "GET, POST";
}

impl Display for ParseRequestError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(err) => return Display::fmt(err, f),
            Self::InvalidRequest(err) | Self::NotARequest(err) => {
                return write!(f, "Invalid request: {err}");
            }
            Self::InvalidFilesMap(err) => return write!(f, "Invalid files map: {err}"),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => return write!(f, "Invalid multipart data: {err}"),
            Self::MissingOperatorsPart => "Missing \"operators\" part",
            Self::MissingMapPart => "Missing \"map\" part",
            Self::NotUpload => "It's not an upload operation",
            Self::MissingFile(_) => "A file that the map names is missing",
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => "The server could not store the files",
            Self::PayloadTooLarge(_) | Self::BodyTooLarge => "Payload too large",
            Self::TooManyValues(_) => "The JSON of the request has too many values",
            Self::InvalidBodyEncoding => "The body is not encoded the way its headers say",
            Self::TooManyFiles(_) => "Too many files",
            Self::UnsupportedBatch => "Batch requests are not supported",
            Self::BatchTooLarge(_) => "Too many requests in one batch",
            Self::UnsupportedMultipart => {
                "This server does not take uploads: it is built without the feature `multipart`"
            }
            Self::UnsupportedContentType => {
                "The content type has to be one of a GraphQL request, such as application/json"
            }
            Self::UnsupportedContentEncoding => {
                "The body has a content encoding, which this server does not decode"
            }
            Self::UnsupportedMethod => "GraphQL only supports GET and POST requests",
            Self::MissingPreflightHeader => {
                "This request could come from any web page. Send a header that needs a CORS \
                 preflight request, such as x-graphql-turbo-preflight or the one this server is \
                 set up with"
            }
            Self::NotAcceptable => {
                "The header Accept has to allow application/graphql-response+json or \
                 application/json"
            }
        })
    }
}

impl std::error::Error for ParseRequestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ParseRequestError {
    /// An integration can only send an [`io::Error`](std::io::Error) through the
    /// body, so one that has a [`ParseRequestError`] is that error.
    fn from(err: std::io::Error) -> Self {
        err.downcast().unwrap_or_else(Self::Io)
    }
}

#[cfg(feature = "multipart")]
impl From<MultipartError> for ParseRequestError {
    fn from(err: MultipartError) -> Self {
        Self::InvalidMultipart(err)
    }
}
