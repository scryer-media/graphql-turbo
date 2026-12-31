// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A helper module that supports HTTP
//!

mod accept;
mod body;
#[cfg(test)]
mod book;
mod condition;
mod exchange;
mod format;
#[cfg(feature = "graphiql")]
mod graphiql_source;
#[cfg(feature = "incremental-delivery")]
mod incremental;
mod interval;
pub(crate) mod json_values;
#[cfg(feature = "multipart")]
mod multipart;
mod multipart_options;
#[cfg(feature = "multipart")]
mod multipart_reader;
mod multipart_response;
#[cfg(feature = "multipart")]
#[allow(unsafe_code)]
mod multipart_scan;
mod multipart_subscribe;
mod operations;
mod origin;
mod query_string;
mod request_options;
mod rest_of_body;
mod shutdown;
mod websocket;

/// How many bytes of a long response a web server is given at once: 16 KiB. It gets more when
/// that is on its way, so this is also what a slow client has to take in the time of a
/// `write_timeout`.
///
/// It is the longest [`WsMessage::Part`], and the longest piece of a
/// [`ResponseBody::Stream`].
pub const MAX_PIECE_SIZE: usize = 16 * 1024;

/// The types of the crates `bytes` and `http` that requests and responses are made of.
#[doc(no_inline)]
pub use ::{
    bytes::Bytes,
    http::{HeaderMap, HeaderName, HeaderValue, Response as HttpResponse, StatusCode, Version},
};
pub use accept::{RequestRefusal, response_format};
#[cfg(feature = "multipart")]
pub(crate) use body::{DynBody, parse_batch};
pub use body::{
    JsonBody, parse_query_string, receive_batch_body, receive_batch_json, receive_body,
    receive_json,
};
pub(crate) use condition::Condition;
pub use exchange::{
    Exchange, IncomingRequest, RequestBody, RequestHead, RequestHeaders, ResponseBody,
};
pub use format::ResponseFormat;
pub(crate) use format::Statuses;
#[cfg(feature = "graphiql")]
pub use graphiql_source::{Credentials, GraphiQLSource};
#[cfg(feature = "incremental-delivery")]
pub(crate) use incremental::Subscribed;
pub use multipart_options::MultipartOptions;
pub use multipart_response::MultipartResponseOptions;
pub use multipart_subscribe::accepts_multipart_mixed;
pub(crate) use operations::Room;
pub use origin::{InvalidOrigin, OriginPolicy, OriginRefused};
pub use request_options::{RequestOptions, RequestSource, check_request};
pub use rest_of_body::RefusedBody;
pub use shutdown::{Shutdown, ShutdownDone};
pub use websocket::{
    ALL_WEBSOCKET_PROTOCOLS, AcceptedWebSocket, DEFAULT_CONNECTION_INIT_TIMEOUT,
    DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_MAX_FRAME_SIZE, DEFAULT_MAX_OPERATIONS,
    DEFAULT_MAX_OPERATIONS_SIZE, DEFAULT_WRITE_TIMEOUT, MessageTransport,
    Protocols as WebSocketProtocols, ServeWebSocket, UnknownWebSocketProtocol, WebSocketConnection,
    WebSocketHandle, WebSocketOptions, WebSocketRefusal, WsCloseCode, WsClosed, WsFrame, WsMessage,
    WsPart, WsTransport,
};
