// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Why a connection is closed.

use super::Protocols;

/// What a connection is closed with. The codes from 4400 on are those of the
/// `graphql-transport-ws` protocol, and the others are those of WebSockets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WsCloseCode {
    /// 1000: the client closed the connection, and this is the answer.
    Normal,
    /// 1001: the server stops.
    GoingAway,
    /// 1002: something is not as the protocol says.
    ProtocolError,
    /// 1009: a message or a frame is larger than a limit.
    TooLarge,
    /// 1011: the older protocol has no code of its own for this.
    InternalError,
    /// 3008: nothing came from the client for too long.
    Timeout,
    /// 4400: the message is not one of the protocol.
    InvalidMessage,
    /// 4401: an operation came before the connection was accepted.
    Unauthorized,
    /// 4403: the connection was not accepted, or may no longer be open. See
    /// [`WebSocketHandle`](crate::http::WebSocketHandle).
    Forbidden,
    /// 4408: the message that initialises the connection did not come in time.
    InitTimeout,
    /// 4409: there is an operation of this id already.
    SubscriberExists,
    /// 4429: the message that initialises the connection came twice.
    TooManyInits,
}

impl WsCloseCode {
    /// The number that a close frame has.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Normal => 1000,
            Self::GoingAway => 1001,
            Self::ProtocolError => 1002,
            Self::TooLarge => 1009,
            Self::InternalError => 1011,
            Self::Timeout => 3008,
            Self::InvalidMessage => 4400,
            Self::Unauthorized => 4401,
            Self::Forbidden => 4403,
            Self::InitTimeout => 4408,
            Self::SubscriberExists => 4409,
            Self::TooManyInits => 4429,
        }
    }

    /// That of a message which is not one of the protocol.
    pub(super) const fn invalid(protocol: Protocols) -> Self {
        match protocol {
            Protocols::GraphqlWs => Self::ProtocolError,
            Protocols::GraphqlTransportWs => Self::InvalidMessage,
        }
    }
}

impl From<WsCloseCode> for u16 {
    fn from(code: WsCloseCode) -> Self {
        code.code()
    }
}
