// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! WebSocket transport for subscription

use std::{fmt, time::Duration};

use bytes::Bytes;

use crate::http::{RequestHeaders, request_options::text};

mod close;
mod connection;
mod limits;
mod message;
mod options;
mod serve;
mod stream;

use limits::ConnectionLimits;

pub use close::WsCloseCode;
pub use limits::{DEFAULT_MAX_OPERATIONS, DEFAULT_MAX_OPERATIONS_SIZE};
pub use message::ClientMessage;
pub use options::{
    AcceptedWebSocket, DEFAULT_MAX_FRAME_SIZE, DEFAULT_WRITE_TIMEOUT, WebSocketOptions,
    WebSocketRefusal,
};
pub use serve::{ServeWebSocket, WebSocketConnection, WsClosed, WsFrame, WsTransport};
pub use stream::WebSocket;

/// How long a server should wait for the message that initialises a connection.
/// The integrations do so by default.
pub const DEFAULT_CONNECTION_INIT_TIMEOUT: Duration = Duration::from_secs(3);

/// How often a server should ask whether the client is still there. The integrations do so
/// by default.
///
/// A proxy between the two closes a connection on which nothing was sent for some time.
/// That time has to be longer than this one.
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// All known protocols based on WebSocket.
/// The one that a server prefers is the first.
pub const ALL_WEBSOCKET_PROTOCOLS: [&str; 2] = [
    Protocols::PREFERRED[0].sec_websocket_protocol(),
    Protocols::PREFERRED[1].sec_websocket_protocol(),
];

/// An enum representing the various forms of a WebSocket message.
///
/// A [`WsTransport`] has to send each kind, so a new one would be a breaking change on
/// purpose: a `match` on all of them says at compile time that something is missing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
    /// A text WebSocket message
    Text(String),

    /// A part of a text message that has more than [`MAX_PIECE_SIZE`](crate::http::MAX_PIECE_SIZE)
    /// bytes, as one frame. The next message is the next part, until the last one. A character
    /// can be in two of them. Only a [`WebSocketConnection`] has it.
    Part {
        /// What the frame has.
        bytes: Bytes,
        /// Which part of the message it is.
        place: WsPart,
    },

    /// A close message with the close frame.
    Close(WsCloseCode, String),

    /// A ping frame without a payload. Only a
    /// [`WebSocketConnection`] has it.
    Ping,

    /// The answer to [`WsFrame::Ping`], with its payload. Only a
    /// [`WebSocketConnection`] has it.
    Pong(Bytes),
}

/// Which part of a message a [`WsMessage::Part`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsPart {
    /// Its frame says that the message is text, and that there is more.
    First,
    /// Its frame continues the message, and there is more.
    Middle,
    /// Its frame continues the message and ends it.
    Last,
}

impl WsMessage {
    /// The text, if it is a whole one.
    #[must_use]
    pub fn into_text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Part { .. } | Self::Close(..) | Self::Ping | Self::Pong(_) => None,
        }
    }

    /// Why the connection is closed, if this closes it.
    #[must_use]
    pub fn into_close(self) -> Option<(WsCloseCode, String)> {
        match self {
            Self::Close(code, reason) => Some((code, reason)),
            Self::Text(_) | Self::Part { .. } | Self::Ping | Self::Pong(_) => None,
        }
    }
}

/// Which protocol a client speaks over a WebSocket. Each has the name that it has in the
/// header `Sec-WebSocket-Protocol`.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum Protocols {
    /// `graphql-ws`, the older one, which is that of the package
    /// [`subscriptions-transport-ws`](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md).
    GraphqlWs,
    /// `graphql-transport-ws`, which is that of the package
    /// [`graphql-ws`](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md).
    GraphqlTransportWs,
}

impl Protocols {
    /// All of them, and the one that a server prefers first.
    const PREFERRED: [Self; 2] = [Self::GraphqlTransportWs, Self::GraphqlWs];

    /// The protocol to use with a client, from the headers of its HTTP request. Of those
    /// that it names in `Sec-WebSocket-Protocol` this is the first one of
    /// [`ALL_WEBSOCKET_PROTOCOLS`], so the newer one if it has both.
    pub fn negotiate(headers: &impl RequestHeaders) -> Option<Self> {
        let mut preferred = Self::PREFERRED.into_iter();
        preferred.find(|protocol| protocol.is_offered(&mut headers.iter()))
    }

    fn is_offered(self, headers: &mut dyn Iterator<Item = (&str, &[u8])>) -> bool {
        headers
            .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-protocol"))
            .filter_map(|(_, value)| text(value))
            .flat_map(|value| value.split(','))
            .any(|name| self.is_named(name.trim()))
    }

    fn is_named(self, name: &str) -> bool {
        name.eq_ignore_ascii_case(self.sec_websocket_protocol())
    }

    /// Returns the `Sec-WebSocket-Protocol` header value for the protocol
    #[must_use]
    pub const fn sec_websocket_protocol(&self) -> &'static str {
        match self {
            Protocols::GraphqlWs => "graphql-ws",
            Protocols::GraphqlTransportWs => "graphql-transport-ws",
        }
    }
}

impl std::str::FromStr for Protocols {
    type Err = UnknownWebSocketProtocol;

    fn from_str(protocol: &str) -> Result<Self, Self::Err> {
        let mut known = Self::PREFERRED.into_iter();
        let known = known.find(|known| known.is_named(protocol));
        known.ok_or(UnknownWebSocketProtocol)
    }
}

/// The text is the name of no protocol of
/// [`ALL_WEBSOCKET_PROTOCOLS`](crate::http::ALL_WEBSOCKET_PROTOCOLS). It is not in here, as a
/// client may have chosen it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownWebSocketProtocol;

impl fmt::Display for UnknownWebSocketProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("`Sec-WebSocket-Protocol` has to be `graphql-transport-ws` or `graphql-ws`")
    }
}

impl std::error::Error for UnknownWebSocketProtocol {}
