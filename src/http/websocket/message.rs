// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The messages of the two protocols, from the client and to it.

use std::fmt;

use bytes::Bytes;
use graphql_turbo_value::json::{self, Limited, Refused};
use serde_core::de::{Error as _, IgnoredAny, MapAccess, Visitor};

use super::{Protocols, WsMessage};
use crate::{Request, Response, ServerError, Value, error_code::wire_names, members::Named};

/// What came from the client.
#[allow(
    clippy::large_enum_variant,
    reason = "a message is the usual case, and a box would be one more allocation for each"
)]
pub(super) enum Received {
    Message(ClientMessage),
    Invalid(json::Error),
    /// It has too many values.
    TooManyValues,
    /// It has too many bytes.
    TooLarge,
    Ping(Bytes),
    /// Only says that the client is there.
    Alive,
    /// The client closes the connection.
    Close,
}

impl From<json::Result<ClientMessage>> for Received {
    fn from(message: json::Result<ClientMessage>) -> Self {
        match message {
            Ok(message) => Self::Message(message),
            Err(err) => Self::Invalid(err),
        }
    }
}

/// `max_values` is how many values it may have.
pub(super) fn read(message: &[u8], max_values: usize) -> Received {
    match Limited::from_slice(message, max_values) {
        Ok(message) => ClientMessage::parse(message).into(),
        Err(Refused::TooManyValues) => Received::TooManyValues,
        Err(Refused::Json(err)) => Received::Invalid(err),
    }
}

/// A websocket message received from the client
#[allow(clippy::large_enum_variant)] // Request is at fault
pub enum ClientMessage {
    /// A new connection
    ConnectionInit {
        /// Optional init payload from the client
        payload: Option<Value>,
    },
    /// The start of an operation in the `graphql-ws` protocol
    Start {
        /// Message ID
        id: String,
        /// The GraphQL Request - this can be modified by protocol implementors
        /// to add files uploads.
        payload: Request,
    },
    /// The start of an operation in the `graphql-transport-ws` protocol
    Subscribe {
        /// Message ID
        id: String,
        /// The GraphQL Request - this can be modified by protocol implementors
        /// to add files uploads.
        payload: Request,
    },
    /// The end of an operation in the `graphql-ws` protocol
    Stop {
        /// Message ID
        id: String,
    },
    /// The end of an operation in the `graphql-transport-ws` protocol
    Complete {
        /// Message ID
        id: String,
    },
    /// Connection terminated by the client, in the `graphql-ws` protocol
    ConnectionTerminate,
    /// Useful for detecting failed connections, displaying latency metrics or
    /// other types of network probing.
    ///
    /// Reference: <https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#ping>
    Ping {
        /// Additional details about the ping.
        payload: Option<Value>,
    },
    /// The response to the Ping message.
    ///
    /// Reference: <https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong>
    Pong {
        /// Additional details about the pong. Always `None` in a message that was
        /// read, as nothing needs them.
        payload: Option<Value>,
    },
}

/// Reads a message, whose type says what its payload is.
struct Message {
    /// The type, if the message was read before and the payload came first.
    ty: Option<MessageType>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a message is the usual case, and a box would be one more allocation for each"
)]
enum Read {
    Message(ClientMessage),
    /// It has this type, which came after the payload. So the payload was left out, and
    /// takes no memory until it is read as what it is.
    Again(MessageType),
}

impl<'de> Visitor<'de> for Message {
    type Value = Read;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a message")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Read, A::Error> {
        let mut ty = self.ty;
        let (mut has_type, mut has_payload, mut skipped) = (false, false, false);
        let (mut id, mut request, mut value) = (None, None, None);
        while let Some(name) = map.next_key_seed(Named(Member::from_wire))? {
            match name {
                Some(Member::Type) if !has_type => {
                    let Some(known) = map.next_value_seed(Named(MessageType::from_wire))? else {
                        return Err(A::Error::custom("a message of an unknown type"));
                    };
                    has_type = true;
                    ty = Some(known);
                }
                // It may be one of a message that has none.
                Some(Member::Id) if id.is_none() => id = Some(map.next_value::<Value>()?),
                Some(Member::Payload) if !has_payload => {
                    has_payload = true;
                    match ty {
                        Some(MessageType::Start | MessageType::Subscribe) => {
                            request = Some(map.next_value()?);
                        }
                        Some(MessageType::ConnectionInit | MessageType::Ping) => {
                            value = map.next_value()?;
                        }
                        // Nothing reads that of another one.
                        Some(
                            MessageType::Stop
                            | MessageType::Complete
                            | MessageType::ConnectionTerminate
                            | MessageType::Pong,
                        )
                        | None => {
                            skipped = ty.is_none();
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Some(name) => return Err(A::Error::duplicate_field(name.as_str())),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }

        let Some(ty) = ty else {
            return Err(A::Error::missing_field("type"));
        };
        let has_payload = match ty {
            MessageType::Start
            | MessageType::Subscribe
            | MessageType::ConnectionInit
            | MessageType::Ping => true,
            MessageType::Stop
            | MessageType::Complete
            | MessageType::ConnectionTerminate
            | MessageType::Pong => false,
        };
        if skipped && has_payload {
            return Ok(Read::Again(ty));
        }
        let id = || match id {
            Some(Value::String(id)) => Ok(id),
            Some(_) => Err(A::Error::custom("the id is no string")),
            None => Err(A::Error::missing_field("id")),
        };
        let request = || request.ok_or_else(|| A::Error::missing_field("payload"));
        Ok(Read::Message(match ty {
            MessageType::ConnectionInit => ClientMessage::ConnectionInit { payload: value },
            MessageType::Start => ClientMessage::Start {
                id: id()?,
                payload: request()?,
            },
            MessageType::Subscribe => ClientMessage::Subscribe {
                id: id()?,
                payload: request()?,
            },
            MessageType::Stop => ClientMessage::Stop { id: id()? },
            MessageType::Complete => ClientMessage::Complete { id: id()? },
            MessageType::ConnectionTerminate => ClientMessage::ConnectionTerminate,
            MessageType::Ping => ClientMessage::Ping { payload: value },
            MessageType::Pong => ClientMessage::Pong { payload: None },
        }))
    }
}

wire_names! {
    /// The type of a message of a client.
    MessageType;
    ConnectionInit = "connection_init",
    Start = "start",
    Subscribe = "subscribe",
    Stop = "stop",
    Complete = "complete",
    ConnectionTerminate = "connection_terminate",
    Ping = "ping",
    Pong = "pong",
}

wire_names! {
    /// What a message of a client is made of.
    Member;
    Type = "type",
    Id = "id",
    Payload = "payload",
}

impl ClientMessage {
    /// Creates a ClientMessage from an array of bytes
    pub fn from_bytes<T>(message: T) -> json::Result<Self>
    where
        T: AsRef<[u8]>,
    {
        Self::parse(Limited::with_any_values(message.as_ref())?)
    }

    fn parse(message: Limited<'_>) -> json::Result<Self> {
        let mut ty = None;
        loop {
            match message.read(Message { ty })? {
                Read::Message(message) => return Ok(message),
                Read::Again(known) => ty = Some(known),
            }
        }
    }
}

/// A message to the client.
pub(super) enum ServerMessage<'a> {
    /// Why the connection could not be made.
    ConnectionError(&'a str),
    ConnectionAck,
    /// The next response of the subscription with this id.
    Next(Protocols, &'a str, Response),
    /// Why the operation with this id was not executed. Nothing comes after it.
    Error(Protocols, &'a str, &'a [ServerError]),
    /// The end of the operation with this id.
    Complete(&'a str),
    /// Only says that the connection is alive.
    KeepAlive,
    /// Asks the client whether it is there.
    Ping,
    /// The response to the Ping message.
    ///
    /// https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong
    Pong(Option<&'a Value>),
}

impl ServerMessage<'_> {
    fn into_json(self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::ConnectionError(message) => {
                out.extend_from_slice(b"{\"type\":\"connection_error\",\"payload\":{\"message\":");
                json::write_str(&mut out, message);
                out.push(b'}');
            }
            Self::ConnectionAck => out.extend_from_slice(b"{\"type\":\"connection_ack\""),
            Self::Next(protocol, id, response) => {
                // Mostly exactly as long as the message.
                let around = r#"{"type":"next","id":"","payload":{"data":}}"#.len();
                out.reserve_exact(around + id.len() + response.json_size_hint());
                out.extend_from_slice(match protocol {
                    Protocols::GraphqlWs => b"{\"type\":\"data\",\"id\":",
                    Protocols::GraphqlTransportWs => b"{\"type\":\"next\",\"id\":",
                });
                json::write_str(&mut out, id);
                out.extend_from_slice(b",\"payload\":");
                return response.into_json_between(out, b"}");
            }
            Self::Error(protocol, id, errors) => {
                out.extend_from_slice(b"{\"type\":\"error\",\"id\":");
                json::write_str(&mut out, id);
                out.extend_from_slice(b",\"payload\":");
                match (protocol, errors) {
                    (Protocols::GraphqlWs, [error, ..]) => {
                        error.write_json(&mut out);
                    }
                    _ => json::write_list(&mut out, errors, |out, error| error.write_json(out)),
                }
            }
            Self::KeepAlive => out.extend_from_slice(b"{\"type\":\"ka\""),
            Self::Ping => out.extend_from_slice(b"{\"type\":\"ping\""),
            Self::Complete(id) => {
                out.extend_from_slice(b"{\"type\":\"complete\",\"id\":");
                json::write_str(&mut out, id);
            }
            Self::Pong(payload) => {
                out.extend_from_slice(b"{\"type\":\"pong\"");
                if let Some(payload) = payload {
                    out.extend_from_slice(b",\"payload\":");
                    payload.write_json(&mut out);
                }
            }
        }
        out.push(b'}');
        out
    }
}

impl From<ServerMessage<'_>> for WsMessage {
    fn from(message: ServerMessage<'_>) -> Self {
        // It is made of strings, so this never has to replace anything.
        WsMessage::Text(
            String::from_utf8(message.into_json())
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value;

    #[test]
    fn server_messages() {
        let response = || Response::new(value!({"a": 1}));
        let errors = [ServerError::new("a", None), ServerError::new("b", None)];
        let (transport, graphql) = (Protocols::GraphqlWs, Protocols::GraphqlTransportWs);
        for (message, json) in [
            (
                ServerMessage::ConnectionError("no \"token\""),
                r#"{"type":"connection_error","payload":{"message":"no \"token\""}}"#,
            ),
            (ServerMessage::ConnectionAck, r#"{"type":"connection_ack"}"#),
            (
                ServerMessage::Next(transport, "\"", response()),
                r#"{"type":"data","id":"\"","payload":{"data":{"a":1}}}"#,
            ),
            (
                ServerMessage::Next(graphql, "1", response()),
                r#"{"type":"next","id":"1","payload":{"data":{"a":1}}}"#,
            ),
            (
                ServerMessage::Error(transport, "1", &errors),
                r#"{"type":"error","id":"1","payload":{"message":"a"}}"#,
            ),
            (
                ServerMessage::Error(graphql, "1", &errors),
                r#"{"type":"error","id":"1","payload":[{"message":"a"},{"message":"b"}]}"#,
            ),
            (ServerMessage::KeepAlive, r#"{"type":"ka"}"#),
            (
                ServerMessage::Complete("1"),
                r#"{"type":"complete","id":"1"}"#,
            ),
            (ServerMessage::Pong(None), r#"{"type":"pong"}"#),
            (
                ServerMessage::Pong(Some(&value!({"at": [1.5, null]}))),
                r#"{"type":"pong","payload":{"at":[1.5,null]}}"#,
            ),
        ] {
            assert_eq!(WsMessage::from(message), WsMessage::Text(json.to_string()));
        }
    }
}
