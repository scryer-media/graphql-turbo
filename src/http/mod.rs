//! A helper module that supports HTTP
//!
//! Without the feature `resolvers` there is only [`ResponseFormat`].

#[cfg(feature = "resolvers")]
mod accept;
#[cfg(feature = "resolvers")]
mod body;
mod format;
#[cfg(all(feature = "resolvers", feature = "graphiql"))]
mod graphiql_source;
#[cfg(all(feature = "resolvers", feature = "multipart"))]
mod multipart;
#[cfg(feature = "resolvers")]
mod multipart_options;
#[cfg(all(feature = "resolvers", feature = "multipart"))]
mod multipart_reader;
#[cfg(all(feature = "resolvers", feature = "multipart"))]
#[allow(unsafe_code)]
mod multipart_scan;
#[cfg(feature = "resolvers")]
mod multipart_subscribe;
#[cfg(feature = "resolvers")]
mod operations;
#[cfg(feature = "resolvers")]
mod query_string;
#[cfg(feature = "resolvers")]
mod request_options;
#[cfg(feature = "resolvers")]
mod websocket;

#[cfg(feature = "resolvers")]
pub use accept::{RequestRefusal, response_format};
#[cfg(all(feature = "resolvers", feature = "multipart"))]
pub(crate) use body::{DynBody, parse_batch};
#[cfg(feature = "resolvers")]
pub use body::{
    parse_query_string, receive_batch_body, receive_batch_json, receive_body, receive_json,
};
pub use format::ResponseFormat;
#[cfg(all(feature = "resolvers", feature = "graphiql"))]
pub use graphiql_source::{Credentials, GraphiQLSource};
#[cfg(feature = "resolvers")]
pub use multipart_options::MultipartOptions;
#[cfg(feature = "resolvers")]
pub use multipart_subscribe::{create_multipart_mixed_stream, is_accept_multipart_mixed};
#[cfg(feature = "resolvers")]
pub use request_options::{RequestOptions, RequestSource, check_request};
#[cfg(feature = "resolvers")]
pub use websocket::{
    ALL_WEBSOCKET_PROTOCOLS, ClientMessage, DEFAULT_CONNECTION_INIT_TIMEOUT,
    DEFAULT_MAX_OPERATIONS, DefaultOnConnInitType, DefaultOnPingType,
    Protocols as WebSocketProtocols, WebSocket, WsMessage, default_on_connection_init,
    default_on_ping,
};
