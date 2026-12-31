// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{self, Display, Formatter};

#[cfg(feature = "resolvers")]
use http::StatusCode;

#[cfg(feature = "resolvers")]
use crate::http::{ResponseFormat, Statuses};
use crate::{Value, limit_table::limit_table};

/// A closed list of names that clients get, each with the variant that stands for it.
macro_rules! wire_names {
    (
        $(#[$list_doc:meta])*
        $list:ident;
        $($(#[$doc:meta])* $variant:ident = $wire:literal,)*
    ) => {
        $(#[$list_doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $list {
            $($(#[$doc])* $variant,)*
        }

        #[allow(dead_code, reason = "a list of this crate alone may not need all of it")]
        impl $list {
            /// All of them.
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            /// The name as it is sent.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }

            /// The one that is sent as `name`, or `None` if this library has no such
            /// name.
            #[must_use]
            pub fn from_wire(name: &str) -> Option<Self> {
                match name {
                    $($wire => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

#[cfg(feature = "resolvers")]
pub(crate) use wire_names;

wire_names! {
    /// What went wrong, for a client to decide on.
    ///
    /// Every error that this library makes has one of these. It is sent as the
    /// `code` in the `extensions` of the error. The names stay the same, unlike the
    /// messages, which are only for people to read.
    ///
    /// The error of a resolver has the code that the resolver gives it, or none.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn page(&self, number: i32) -> Result<i32> {
    ///         if number < 1 {
    ///             return Err(Error::coded(ErrorCode::BadUserInput, "There is no such page."));
    ///         }
    ///         Ok(number)
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let response = schema.execute("{ page(number: 0) }").await;
    /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    /// let response = schema.execute("{ pages }").await;
    /// assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
    /// # });
    /// ```
    ErrorCode;
    /// The query is not a GraphQL document.
    ParseFailed = "GRAPHQL_PARSE_FAILED",
    /// The query does not fit the schema.
    ValidationFailed = "GRAPHQL_VALIDATION_FAILED",
    /// There are more validation errors than `limit_validation_errors` allows. This
    /// comes after those that were found by then, and the rest of the document was
    /// not checked. The extensions have the `limit`.
    TooManyValidationErrors = "TOO_MANY_VALIDATION_ERRORS",
    /// The selections of fields with one name are merged in more combinations than
    /// `limit_field_comparisons` allows. The extensions have the `limit`.
    TooManyFieldComparisons = "TOO_MANY_FIELD_COMPARISONS",
    /// More objects calculate the complexity of fields that are selected on interfaces than
    /// `limit_field_comparisons` allows. The extensions have the `limit`.
    TooManyComplexityCalculations = "TOO_MANY_COMPLEXITY_CALCULATIONS",
    /// The operations of a document go through the fragments that they share too often. What
    /// is allowed grows with the document.
    TooManyFragmentVisits = "TOO_MANY_FRAGMENT_VISITS",
    /// An argument or a variable has a value that its type or a validator of your
    /// own does not allow. The validators of the library have codes of their own.
    BadUserInput = "BAD_USER_INPUT",
    /// A number is greater than `maximum` allows. The extensions have the `limit`
    /// and the `actual` number.
    ValueTooLarge = "VALUE_TOO_LARGE",
    /// A number is less than `minimum` allows. The extensions have the `limit` and
    /// the `actual` number.
    ValueTooSmall = "VALUE_TOO_SMALL",
    /// A number is 0, or not a multiple of that in `multiple_of`, which is the
    /// `limit` in the extensions. They have the `actual` number as well.
    ValueNotMultiple = "VALUE_NOT_MULTIPLE",
    /// A string is longer than `max_length` or `chars_max_length` allows. The
    /// extensions have the `limit`, the `actual` length and the `unit` of both,
    /// `BYTES` or `CHARACTERS`.
    ValueTooLong = "VALUE_TOO_LONG",
    /// A string is shorter than `min_length` or `chars_min_length` allows. The
    /// extensions have the `limit`, the `actual` length and the `unit` of both,
    /// `BYTES` or `CHARACTERS`.
    ValueTooShort = "VALUE_TOO_SHORT",
    /// A list has more items than `max_items` allows. The extensions have the
    /// `limit` and the `actual` number of them.
    TooManyItems = "TOO_MANY_ITEMS",
    /// A list has fewer items than `min_items` allows. The extensions have the
    /// `limit` and the `actual` number of them.
    TooFewItems = "TOO_FEW_ITEMS",
    /// A string does not match the pattern of the validator `regex`. The
    /// extensions have the `pattern`.
    ValuePatternMismatch = "VALUE_PATTERN_MISMATCH",
    /// The document has no operation of the requested name, or has several and
    /// the request names none.
    OperationResolutionFailure = "OPERATION_RESOLUTION_FAILURE",
    /// The schema or the transport has no operations of this type.
    OperationNotSupported = "OPERATION_NOT_SUPPORTED",
    /// What came over HTTP can be read, but is not a GraphQL request.
    BadRequest = "BAD_REQUEST",
    /// The body of a request, or the variables or the extensions in its URL, are not
    /// JSON. The extensions have the `line` and the `column`, if they are known.
    InvalidJson = "INVALID_JSON",
    /// The body of a request did not arrive as a whole.
    BodyNotReceived = "BODY_NOT_RECEIVED",
    /// The server is at fault, not the request.
    InternalServerError = "INTERNAL_SERVER_ERROR",
    /// The fields are nested deeper than `limit_depth` allows. The extensions
    /// have the `limit` and the `actual` depth.
    QueryTooDeep = "QUERY_TOO_DEEP",
    /// The query costs more than `limit_complexity` allows. The extensions have
    /// the `limit` and the `actual` complexity.
    QueryTooComplex = "QUERY_TOO_COMPLEX",
    /// The fields are nested deeper than `limit_recursive_depth` allows, and then the
    /// extensions have the `limit`. Or a value or a type in the document is nested deeper
    /// than the parser reads, which no setting changes.
    RecursionLimitExceeded = "RECURSION_LIMIT_EXCEEDED",
    /// The selection sets of fields and of fragments are nested deeper than
    /// `limit_nested_selections` allows. The extensions have the `limit`.
    TooManyNestedSelections = "TOO_MANY_NESTED_SELECTIONS",
    /// An operation has more selections, with its fragments written out, than
    /// `limit_selections` allows. The extensions have the `limit`.
    TooManySelections = "TOO_MANY_SELECTIONS",
    /// A document has more items than `limit_document_items` allows. The extensions have the
    /// `limit`.
    TooManyDocumentItems = "TOO_MANY_DOCUMENT_ITEMS",
    /// The lists of an introspection query are nested deeper than
    /// `limit_introspection_depth` allows. The extensions have the `limit`.
    IntrospectionTooDeep = "INTROSPECTION_TOO_DEEP",
    /// More fields of a response have an error than `limit_execution_errors` allows.
    /// A few of the errors come after this one. The extensions have the `limit`.
    TooManyExecutionErrors = "TOO_MANY_EXECUTION_ERRORS",
    /// A response is longer than `limit_response_bytes` allows. The extensions have
    /// the `limit`.
    ResponseTooLarge = "RESPONSE_TOO_LARGE",
    /// Resolvers look at more selections, with a [`Lookahead`](crate::Lookahead) or a
    /// [`SelectionField`](crate::SelectionField), than there is room for in what
    /// `limit_response_bytes` allows. The extensions have the `limit`.
    TooManyLookaheadSelections = "TOO_MANY_LOOKAHEAD_SELECTIONS",
    /// The arguments of a request take more values at once than `limit_input_values`
    /// allows. The extensions have the `limit`.
    TooManyInputValues = "TOO_MANY_INPUT_VALUES",
    /// The fields of a request read more values of arguments, one after the other, than
    /// `limit_input_reads` allows. The extensions have the `limit`.
    TooManyInputReads = "TOO_MANY_INPUT_READS",
    /// The JSON of a request has more values than `max_json_values` allows. The
    /// extensions have the `limit`.
    TooManyJsonValues = "TOO_MANY_JSON_VALUES",
    /// A client opens more operations over one connection than `max_operations` of
    /// a WebSocket allows. The extensions have the `limit`.
    TooManyOperations = "TOO_MANY_OPERATIONS",
    /// A subscription to a shared topic, when as many of them have subscribers as
    /// `max_topics` of its `SharedOptions` allows.
    TooManySubscriptionTopics = "TOO_MANY_SUBSCRIPTION_TOPICS",
    /// A subscriber of shared events is so far behind that some that it has not got are no
    /// longer kept, and `Lag::End` ends its subscription.
    SubscriptionLagged = "SUBSCRIPTION_LAGGED",
    /// An event that is resolved for several subscribers has no answer: a resolver panicked, or
    /// the spawner of the hub refused the task for it or dropped it. The subscription goes on
    /// with the next event.
    SharedEventFailed = "SHARED_EVENT_FAILED",
    /// The options of a hub have `distinct` or `report_skipped`, and a field without
    /// `#[graphql(shared)]` returned one of its streams. The server is at fault, not the request.
    SubscriptionNotShared = "SUBSCRIPTION_NOT_SHARED",
    /// A subscription to shared events after the application closed their hub.
    SubscriptionClosed = "SUBSCRIPTION_CLOSED",
    /// The requests of the operations over one connection hold more bytes than
    /// `max_operations_size` of a WebSocket allows. The extensions have the `limit`.
    OperationsTooLarge = "OPERATIONS_TOO_LARGE",
    /// A client opens an operation over a WebSocket of a server that stops, or one whose
    /// responses it takes in parts. A subscription that it takes in parts ends with this
    /// too. It can open one on another connection.
    ServerShuttingDown = "SERVER_SHUTTING_DOWN",
    /// There are more aliases than `limit_aliases` allows. The extensions have
    /// the `limit`.
    AliasLimitExceeded = "ALIAS_LIMIT_EXCEEDED",
    /// A field has more directives than `limit_directives` allows. The
    /// extensions have the `limit` and the `actual` number.
    DirectiveLimitExceeded = "DIRECTIVE_LIMIT_EXCEEDED",
    /// More custom directives of fields run inside of each other than
    /// `limit_nested_directives` allows. The extensions have the `limit`.
    TooManyNestedDirectives = "TOO_MANY_NESTED_DIRECTIVES",
    /// There are more requests in one body than the server takes. The
    /// extensions have the `limit`.
    BatchTooLarge = "BATCH_TOO_LARGE",
    /// The server takes no list of requests here.
    BatchNotSupported = "BATCH_NOT_SUPPORTED",
    /// The server does not answer questions about its schema.
    IntrospectionDisabled = "INTROSPECTION_DISABLED",
    /// A guard or a resolver of the application returns this if the server does not know who
    /// the client is, which can sign in and send the request again. The library itself never
    /// does. Apollo Server and its clients use the same name.
    Unauthenticated = "UNAUTHENTICATED",
    /// A guard or a resolver of the application returns this if the server knows who the
    /// client is, and this one may not have what it asks for. The library itself never does.
    /// Apollo Server and its clients use the same name.
    Forbidden = "FORBIDDEN",
    /// The HTTP method is not one for this request. The header `Allow` has those
    /// that are.
    MethodNotAllowed = "METHOD_NOT_ALLOWED",
    /// The content type of the request is not one the server reads.
    UnsupportedMediaType = "UNSUPPORTED_MEDIA_TYPE",
    /// The body is compressed, and nothing in front of the server decodes it.
    UnsupportedContentEncoding = "UNSUPPORTED_CONTENT_ENCODING",
    /// The body is not encoded the way its headers say, so it cannot be decoded.
    InvalidBodyEncoding = "INVALID_BODY_ENCODING",
    /// The client accepts no content type that the server answers with.
    NotAcceptable = "NOT_ACCEPTABLE",
    /// Any web page could have made a browser send the request, and it has no
    /// header that shows otherwise.
    PreflightRequired = "PREFLIGHT_REQUIRED",
    /// The request or a file in it is larger than the server allows. The
    /// extensions have the `limit`, in bytes, if it is one of this library.
    PayloadTooLarge = "PAYLOAD_TOO_LARGE",
    /// The multipart body, or the map of its files, is malformed. If the map has a
    /// path that leads to no variable, the extensions have the name of the `part`.
    UploadMalformed = "UPLOAD_MALFORMED",
    /// The multipart body lacks a file that its map names. The extensions have the
    /// name of the `part`.
    UploadMissingFile = "UPLOAD_MISSING_FILE",
    /// The multipart body has a file that its map does not name. The extensions
    /// have the name of the `part`, if it has one.
    UploadUnmappedFile = "UPLOAD_UNMAPPED_FILE",
    /// The multipart body has a part twice, or its map names one twice. The
    /// extensions have the name of the `part`.
    UploadDuplicatePart = "UPLOAD_DUPLICATE_PART",
    /// The multipart body has more files, parts or headers than the server
    /// allows. The extensions have the `limit`.
    UploadLimitExceeded = "UPLOAD_LIMIT_EXCEEDED",
    /// A part of the multipart body has a `Content-Transfer-Encoding` that the
    /// server does not decode. The extensions have the name of the `part`.
    UploadEncodingNotSupported = "UPLOAD_ENCODING_NOT_SUPPORTED",
    /// The server could not store the files of the request. The client can send the
    /// request again.
    UploadStorageFailed = "UPLOAD_STORAGE_FAILED",
    /// A [`DataLoader`](crate::dataloader::DataLoader) ended without a result.
    DataNotLoaded = "DATA_NOT_LOADED",
    /// The server does not know the query of this hash. The client can send the
    /// query with it.
    PersistedQueryNotFound = "PERSISTED_QUERY_NOT_FOUND",
    /// The server has no persisted queries.
    PersistedQueryNotSupported = "PERSISTED_QUERY_NOT_SUPPORTED",
    /// The hash that came with a query is not the one of that query.
    PersistedQueryHashMismatch = "PERSISTED_QUERY_HASH_MISMATCH",
    /// The server only executes the queries of its list, and this is none of them.
    PersistedQueryNotInList = "PERSISTED_QUERY_NOT_IN_LIST",
    /// What the request says about its persisted query is malformed, or of a
    /// version that the server does not know.
    PersistedQueryInvalid = "PERSISTED_QUERY_INVALID",
    /// The program was built without the feature `resolvers`, so it has the schema
    /// and nothing that resolves a value of it.
    SchemaOnly = "SCHEMA_ONLY",
}

/// What the limits of a schema have to do with the errors about them.
macro_rules! limit_kinds {
    (
        refused $({
            $(#[$doc:meta])*
            $kind:ident = $wire:literal => $code:ident $(, $more:ident)*;
            $($number_and_setter:tt)*
        })*
        of_a_value $($rest:tt)*
    ) => {
        wire_names! {
            /// What a schema limits, and a request can use up or go beyond.
            ///
            /// Each has a setter of the [`SchemaBuilder`](crate::SchemaBuilder). The limits of a
            /// single value, such as `limit_decoded_bytes`, are not among them, and neither are
            /// those of a transport. [`ErrorCode::limit_kind`] says which
            /// of them an error is about.
            ///
            /// ```
            /// use graphql_turbo::{ErrorCode, LimitKind};
            ///
            /// assert_eq!(ErrorCode::QueryTooDeep.limit_kind(), Some(LimitKind::Depth));
            /// assert_eq!(ErrorCode::BadUserInput.limit_kind(), None);
            /// ```
            LimitKind;
            $($(#[$doc])* $kind = $wire,)*
        }

        impl LimitKind {
            /// The code of a request that is past the limit. Two of them have a second code
            /// for a part of what they count, which is not told apart here.
            pub(crate) const fn error_code(self) -> ErrorCode {
                match self {
                    $(Self::$kind => ErrorCode::$code,)*
                }
            }
        }

        impl ErrorCode {
            /// The limit of the schema that this error is about, or `None` for any other
            /// error, also for one about a limit of a transport or of a validator.
            #[must_use]
            pub const fn limit_kind(self) -> Option<LimitKind> {
                match self {
                    $(Self::$code $(| Self::$more)* => Some(LimitKind::$kind),)*
                    Self::ParseFailed
                    | Self::ValidationFailed
                    | Self::TooManyFragmentVisits
                    | Self::BadUserInput
                    | Self::ValueTooLarge
                    | Self::ValueTooSmall
                    | Self::ValueNotMultiple
                    | Self::ValueTooLong
                    | Self::ValueTooShort
                    | Self::TooManyItems
                    | Self::TooFewItems
                    | Self::ValuePatternMismatch
                    | Self::OperationResolutionFailure
                    | Self::OperationNotSupported
                    | Self::BadRequest
                    | Self::InvalidJson
                    | Self::BodyNotReceived
                    | Self::TooManyJsonValues
                    | Self::InternalServerError
                    | Self::ServerShuttingDown
                    | Self::TooManyOperations
                    | Self::TooManySubscriptionTopics
                    | Self::SubscriptionLagged
                    | Self::SharedEventFailed
                    | Self::SubscriptionNotShared
                    | Self::SubscriptionClosed
                    | Self::OperationsTooLarge
                    | Self::BatchTooLarge
                    | Self::BatchNotSupported
                    | Self::IntrospectionDisabled
                    | Self::Unauthenticated
                    | Self::Forbidden
                    | Self::MethodNotAllowed
                    | Self::UnsupportedMediaType
                    | Self::UnsupportedContentEncoding
                    | Self::InvalidBodyEncoding
                    | Self::NotAcceptable
                    | Self::PreflightRequired
                    | Self::PayloadTooLarge
                    | Self::UploadMalformed
                    | Self::UploadMissingFile
                    | Self::UploadUnmappedFile
                    | Self::UploadDuplicatePart
                    | Self::UploadLimitExceeded
                    | Self::UploadEncodingNotSupported
                    | Self::UploadStorageFailed
                    | Self::DataNotLoaded
                    | Self::PersistedQueryNotFound
                    | Self::PersistedQueryNotSupported
                    | Self::PersistedQueryHashMismatch
                    | Self::PersistedQueryNotInList
                    | Self::PersistedQueryInvalid
                    | Self::SchemaOnly => None,
                }
            }
        }
    };
}

limit_table!(limit_kinds);

/// The status of the HTTP response to a GraphQL request that was read, but is
/// refused before it is executed. `code` is that of the first error. An extension
/// may refuse a request without one.
///
/// It is 400 for a document that cannot be parsed, and 422 for one that can but is
/// not to be executed with this schema and these variables.
#[cfg(feature = "resolvers")]
pub(crate) const fn status_for(
    code: Option<ErrorCode>,
    negotiated: ResponseFormat,
    statuses: Statuses,
) -> StatusCode {
    match (negotiated, code) {
        (ResponseFormat::LegacyJson, _) => StatusCode::OK,
        // The request has no query, and one without what it needs has this status.
        (_, Some(code)) if statuses.persisted_query && code.is_protocol_reply() => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        (_, code) => status_of(code),
    }
}

/// The status of what is refused with `code`, or without one.
#[cfg(feature = "resolvers")]
pub(crate) const fn status_of(code: Option<ErrorCode>) -> StatusCode {
    match code {
        Some(code) => code.refusal_status(),
        None => StatusCode::BAD_REQUEST,
    }
}

#[cfg(feature = "resolvers")]
impl ErrorCode {
    /// Whether this tells the client to send the request again with its query,
    /// which it does by itself, and so is no failure.
    ///
    /// These have the status 200, whatever content type was negotiated. Another
    /// one makes proxies and some clients drop the body that says what to do. The
    /// specification of GraphQL over HTTP wants another one, which
    /// [`persisted_query_status`](crate::http::RequestOptions::persisted_query_status) sets.
    pub(crate) const fn is_protocol_reply(self) -> bool {
        matches!(
            self,
            Self::PersistedQueryNotFound | Self::PersistedQueryNotSupported
        )
    }

    /// The status of a request that is refused with this code, by the transport or by
    /// GraphQL. No other place has one.
    ///
    /// What is too large as it was sent has 413. What GraphQL makes of it, or the text
    /// of the document, has 422 if it is past a limit.
    pub(crate) const fn refusal_status(self) -> StatusCode {
        match self {
            Self::PersistedQueryNotFound | Self::PersistedQueryNotSupported => StatusCode::OK,
            Self::ParseFailed
            | Self::InvalidJson
            | Self::BodyNotReceived
            | Self::InvalidBodyEncoding
            // An extension refuses with these, and has the status of one without a code.
            | Self::Unauthenticated
            | Self::Forbidden
            | Self::PersistedQueryHashMismatch
            | Self::PersistedQueryInvalid => StatusCode::BAD_REQUEST,
            Self::ValidationFailed
            | Self::TooManyValidationErrors
            | Self::TooManyFieldComparisons
            | Self::TooManyComplexityCalculations
            | Self::TooManyFragmentVisits
            | Self::BadUserInput
            | Self::ValueTooLarge
            | Self::ValueTooSmall
            | Self::ValueNotMultiple
            | Self::ValueTooLong
            | Self::ValueTooShort
            | Self::TooManyItems
            | Self::TooFewItems
            | Self::ValuePatternMismatch
            | Self::OperationResolutionFailure
            | Self::OperationNotSupported
            | Self::BadRequest
            | Self::QueryTooDeep
            | Self::QueryTooComplex
            | Self::RecursionLimitExceeded
            | Self::TooManyNestedSelections
            | Self::TooManySelections
            | Self::TooManyDocumentItems
            | Self::IntrospectionTooDeep
            | Self::TooManyExecutionErrors
            | Self::ResponseTooLarge
            | Self::TooManyLookaheadSelections
            | Self::TooManyInputValues
            | Self::TooManyInputReads
            | Self::TooManyOperations
            | Self::TooManySubscriptionTopics
            | Self::SubscriptionLagged
            | Self::SubscriptionClosed
            | Self::OperationsTooLarge
            | Self::AliasLimitExceeded
            | Self::DirectiveLimitExceeded
            | Self::TooManyNestedDirectives
            | Self::BatchTooLarge
            | Self::BatchNotSupported
            | Self::IntrospectionDisabled
            | Self::PersistedQueryNotInList => StatusCode::UNPROCESSABLE_ENTITY,
            Self::InternalServerError
            | Self::DataNotLoaded
            | Self::SharedEventFailed
            | Self::SubscriptionNotShared
            | Self::UploadStorageFailed => StatusCode::INTERNAL_SERVER_ERROR,
            Self::SchemaOnly => StatusCode::NOT_IMPLEMENTED,
            Self::ServerShuttingDown => StatusCode::SERVICE_UNAVAILABLE,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::UnsupportedMediaType | Self::UnsupportedContentEncoding => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            Self::NotAcceptable => StatusCode::NOT_ACCEPTABLE,
            Self::PayloadTooLarge | Self::TooManyJsonValues | Self::UploadLimitExceeded => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::PreflightRequired
            | Self::UploadMalformed
            | Self::UploadMissingFile
            | Self::UploadUnmappedFile
            | Self::UploadDuplicatePart
            | Self::UploadEncodingNotSupported => StatusCode::BAD_REQUEST,
        }
    }
}

impl Display for ErrorCode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ErrorCode> for Value {
    fn from(code: ErrorCode) -> Self {
        Value::String(code.as_str().to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// The page has these two, and the status that a refusal with them has.
    #[cfg(feature = "resolvers")]
    #[test]
    fn the_table_of_the_codes_of_guards_is_that_of_the_code() {
        let text = crate::book::page("error_codes.md");
        let (_, section) = text
            .split_once("\n## Guards\n")
            .expect("it has the section");
        let (section, _) = section.split_once("\n## ").expect("others are after it");
        let rows: Vec<_> = section
            .lines()
            .filter(|line| line.starts_with("| `"))
            .collect();
        let codes = [ErrorCode::Unauthenticated, ErrorCode::Forbidden];
        assert_eq!(rows.len(), codes.len(), "{section}");
        for (row, code) in rows.iter().zip(codes) {
            let status = code.refusal_status().as_u16();
            assert!(
                row.starts_with(&format!("| `{code}` | {status} | ")),
                "{row}"
            );
        }
    }

    #[test]
    fn codes_are_distinct_and_read_back() {
        let mut seen = HashSet::new();
        for code in ErrorCode::ALL {
            let wire = code.as_str();
            assert!(seen.insert(wire), "{wire} is there twice");
            assert!(
                wire.split('_')
                    .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_uppercase())),
                "{wire}"
            );
            assert_eq!(ErrorCode::from_wire(wire), Some(*code));
        }
        for kind in LimitKind::ALL {
            assert_eq!(LimitKind::from_wire(kind.as_str()), Some(*kind));
            assert_eq!(kind.error_code().limit_kind(), Some(*kind));
        }
        for unknown in ["", "NO_SUCH_CODE", "bad_request"] {
            assert_eq!(ErrorCode::from_wire(unknown), None);
        }
    }
}
