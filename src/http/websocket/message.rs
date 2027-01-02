// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The messages of the two protocols, from the client and to it.

use std::fmt;

use bytes::Bytes;
use graphql_turbo_value::json::{self, DocumentSeed, Limited, Reader, Refused};
use serde_core::de::{Error as _, IgnoredAny, MapAccess, Visitor};

use super::{Protocols, WsMessage};
use crate::{
    Request, Response, ServerError, Value,
    error_code::wire_names,
    members::Named,
    request::{ReadRequest, ReadVariables},
};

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

/// `max_values` is how many values it may have.
pub(super) fn read(message: &[u8], max_values: usize) -> Received {
    match Reader::new(message, max_values).and_then(|message| ClientMessage::read(&message)) {
        Some(message) => Received::Message(message),
        None => read_or_say_why(message, max_values),
    }
}

/// Starts again to find out what is wrong with the message, and where.
#[cold]
#[inline(never)]
fn read_or_say_why(message: &[u8], max_values: usize) -> Received {
    match Limited::from_slice(message, max_values) {
        Ok(message) => match ClientMessage::parse(&message) {
            Ok(message) => Received::Message(message),
            Err(err) => Received::Invalid(err),
        },
        Err(Refused::TooManyValues) => Received::TooManyValues,
        Err(Refused::Json(err)) => Received::Invalid(err),
    }
}

/// A message of the client.
#[allow(clippy::large_enum_variant, reason = "most of them have a request")]
pub(super) enum ClientMessage {
    /// A new connection
    ConnectionInit {
        /// Optional init payload from the client
        payload: Option<Value>,
    },
    /// The start of an operation in the `graphql-ws` protocol
    Start {
        /// Message ID
        id: String,
        /// The GraphQL request
        payload: Request,
    },
    /// The start of an operation in the `graphql-transport-ws` protocol
    Subscribe {
        /// Message ID
        id: String,
        /// The GraphQL request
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
    /// Nothing needs its payload.
    ///
    /// Reference: <https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong>
    Pong,
}

/// Reads a message, whose type says what its payload is.
struct Message<'a> {
    /// The type, if the message was read before and the payload came first.
    ty: Option<MessageType>,
    request: ReadRequest<'a>,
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

impl<'de> Visitor<'de> for Message<'_> {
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
                Some(Member::Id) if id.is_none() => {
                    self.request.check_depth()?;
                    id = Some(map.next_value::<Value>()?);
                }
                Some(Member::Payload) if !has_payload => {
                    has_payload = true;
                    match ty {
                        Some(MessageType::Start | MessageType::Subscribe) => {
                            request = Some(map.next_value_seed(self.request)?);
                        }
                        Some(MessageType::ConnectionInit | MessageType::Ping) => {
                            self.request.check_depth()?;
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
            MessageType::Pong => ClientMessage::Pong,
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
    fn parse(message: &Limited<'_>) -> json::Result<Self> {
        Self::by(message.document_seed(), |visitor| {
            message.read_kept(visitor)
        })
    }

    /// `None` if the message is refused, without the reason.
    fn read(message: &Reader<'_>) -> Option<Self> {
        let read = |visitor: Message<'_>| message.read(visitor).ok_or(());
        Self::by(message.document_seed(), read).ok()
    }

    /// `read` reads the text that the seed is of.
    fn by<'a, E>(
        variables: DocumentSeed<'a>,
        read: impl Fn(Message<'a>) -> Result<Read, E>,
    ) -> Result<Self, E> {
        let request = ReadRequest(ReadVariables::AsTheyAre(variables));
        let mut ty = None;
        loop {
            match read(Message { ty, request })? {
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
    use crate::{Variables, value};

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

    /// Reads it both ways, which are the same.
    fn from_bytes(text: impl AsRef<[u8]>) -> json::Result<ClientMessage> {
        let text = text.as_ref();
        let why = Limited::with_any_values(text).and_then(|text| ClientMessage::parse(&text));
        let read = Reader::new(text, usize::MAX).and_then(|text| ClientMessage::read(&text));
        let text = text.escape_ascii().to_string();
        match (read, why) {
            (Some(read), Ok(why)) => {
                assert_eq!(shown(&read), shown(&why), "{text}");
                Ok(read)
            }
            // These are no value, so what they are in may only be ignored. The reader leaves
            // that to the library.
            (None, Ok(why)) => {
                assert!(text.contains("e999") || text.contains("ud800"), "{text}");
                Ok(why)
            }
            (None, Err(why)) => Err(why),
            (Some(_), Err(why)) => panic!("{text} is refused: {why}"),
        }
    }

    fn shown(message: &ClientMessage) -> String {
        match message {
            ClientMessage::ConnectionInit { payload } => format!("init {payload:?}"),
            ClientMessage::Start { id, payload } => format!("start {id:?} {payload:?}"),
            ClientMessage::Subscribe { id, payload } => format!("subscribe {id:?} {payload:?}"),
            ClientMessage::Stop { id } => format!("stop {id:?}"),
            ClientMessage::Complete { id } => format!("complete {id:?}"),
            ClientMessage::ConnectionTerminate => "terminate".to_owned(),
            ClientMessage::Ping { payload } => format!("ping {payload:?}"),
            ClientMessage::Pong => "pong".to_owned(),
        }
    }

    /// With spaces everywhere, in every order, and cut off at every byte.
    #[test]
    fn a_message_is_read_as_a_whole_or_not_at_all() {
        let query = r#"{"query":"{ a(b: \"c\") }","variables":{"v":[1,{}]},"extensions":{"e":1}}"#;
        let junk = r#"[{"id":[1,"]"],"type":{}},null]"#;
        for ty in ["subscribe", "start"] {
            let members = [
                ("type", format!("{ty:?}")),
                ("id", "\"7\"".to_owned()),
                ("payload", query.to_owned()),
                ("more", junk.to_owned()),
            ];
            for start in 0..members.len() {
                let mut members = members.clone();
                members.rotate_left(start);
                for is_reversed in [false, true] {
                    if is_reversed {
                        members.reverse();
                    }
                    for space in ["", " ", "\n\t", "\r\n                    "] {
                        let fields: Vec<_> = (members.iter())
                            .map(|(name, value)| {
                                format!("{space}\"{name}\"{space}:{space}{value}{space}")
                            })
                            .collect();
                        let text = format!("{space}{{{}}}{space}", fields.join(","));
                        let (id, request) = request_of(&text).unwrap();
                        assert_eq!(id, "7");
                        assert_eq!(request.query, "{ a(b: \"c\") }");
                        assert_eq!(
                            request.variables,
                            Variables::from_value(value!({"v": [1, {}]}))
                        );
                        assert_eq!(request.extensions["e"], value!(1));
                        if space.len() <= 1 {
                            for end in 0..text.trim_end().len() {
                                assert!(from_bytes(&text[..end]).is_err(), "{text} to {end}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// The message, its members, and the values in them.
    #[test]
    fn the_values_of_a_message_are_counted_once() {
        for (text, values) in [
            (r#"{"type":"ping"}"#, 2),
            (r#"{"type":"ping","payload":{"a":[1,2]}}"#, 6),
            (r#"{"payload":{"a":[1,2]},"type":"ping"}"#, 6),
            (
                r#"{"payload":{"query":"{a}","variables":{"b":1}},"id":"1","type":"start"}"#,
                7,
            ),
            (r#"{"type":"stop","id":"1","more":[[],{}]}"#, 6),
        ] {
            for max in 1..values + 3 {
                let fits = max >= values;
                let own = Reader::new(text.as_bytes(), max).unwrap();
                assert_eq!(ClientMessage::read(&own).is_some(), fits, "{text}, {max}");
                let is_past = matches!(read(text.as_bytes(), max), Received::TooManyValues);
                assert_eq!(is_past, !fits, "{text}, {max}");
            }
        }
    }

    fn request_of(text: &str) -> Option<(String, Request)> {
        match from_bytes(text) {
            Ok(ClientMessage::Start { id, payload } | ClientMessage::Subscribe { id, payload }) => {
                Some((id, payload))
            }
            Ok(_) => panic!("another message"),
            Err(_) => None,
        }
    }

    /// The message with its members in each order.
    fn orders(ty: &str, payload: &str) -> Vec<String> {
        let members = [
            format!(r#""type":{ty}"#),
            r#""id":"\u0031""#.to_string(),
            format!(r#""payload":{payload}"#),
        ];
        let mut texts = Vec::new();
        for [a, b, c] in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            texts.push(format!(
                r#"{{{},"more":[{{}}],{},{}}}"#,
                members[a], members[b], members[c]
            ));
        }
        texts
    }

    #[test]
    fn a_request_is_read_in_any_order() {
        let payload = r#"{"query":"{ a }","operationName":"\u0061","variables":{"n":18446744073709551615,"f":1.5,"l":[null,-1]},"other":1,"extensions":{"x":{"y":true}}}"#;
        for ty in [r#""start""#, r#""subscribe""#, r#""subscr\u0069be""#] {
            for text in orders(ty, payload) {
                let (id, request) = request_of(&text).unwrap_or_else(|| panic!("{text}"));
                assert_eq!(id, "1");
                assert_eq!(request.query, "{ a }");
                assert_eq!(request.operation_name.as_deref(), Some("a"));
                assert_eq!(
                    crate::to_value(&request.variables).unwrap(),
                    value!({ "n": 18446744073709551615u64, "f": 1.5, "l": [null, -1] })
                );
                assert_eq!(request.extensions["x"], value!({ "y": true }));
            }
        }
    }

    #[test]
    fn no_variables_are_read_in_any_order() {
        for members in [
            "",
            r#","variables":{}"#,
            r#","variables":null"#,
            r#","variables" : { } "#,
            r#","v\u0061riables":{}"#,
        ] {
            for text in orders(r#""subscribe""#, &format!(r#"{{"query":"q"{members}}}"#)) {
                let (_, request) = request_of(&text).unwrap_or_else(|| panic!("{text}"));
                assert_eq!(request.query, "q", "{text}");
                assert_eq!(request.variables, Variables::default(), "{text}");
            }
        }
    }

    #[test]
    fn what_is_no_request_is_refused_in_any_order() {
        let deep = format!(
            r#"{{"query":"{{a}}","variables":{{"a":{}{}}}}}"#,
            "[".repeat(5000),
            "]".repeat(5000)
        );
        for payload in [
            "null",
            "1",
            "[]",
            "{}",
            r#""{ a }""#,
            r#"{"query":1}"#,
            r#"{"query":null}"#,
            r#"{"query":"{ a }","variables":1}"#,
            r#"{"query":"{ a }","query":"{ b }"}"#,
            r#"{"query":"{ a }","variables":{"n":1e999}}"#,
            &deep,
        ] {
            let read: Vec<_> = orders(r#""subscribe""#, payload)
                .iter()
                .map(|text| request_of(text).is_none())
                .collect();
            assert_eq!(read, [true; 6], "{}", &payload[..payload.len().min(60)]);
        }
        for ty in ["null", "1", "[]", r#""other""#, r#""Start""#, r#""""#] {
            for text in orders(ty, r#"{"query":"{ a }"}"#) {
                assert!(from_bytes(&text).is_err(), "{text}");
            }
        }
    }

    #[test]
    fn others_have_what_they_need() {
        for (text, is_read) in [
            (r#"{"type":"connection_init"}"#, true),
            (r#"{"payload":null,"type":"connection_init"}"#, true),
            (r#"{"type":"connection_init","payload":[1]}"#, true),
            (r#"{"type":"ping","id":1}"#, true),
            (r#"{"type":"pong","payload":{"a":1}}"#, true),
            (r#"{"type":"connection_terminate","payload":{}}"#, true),
            (r#"{"type":"complete","id":"1"}"#, true),
            (r#"{"id":"1","type":"stop"}"#, true),
            (r#"{"payload":{"a":1e999},"type":"pong"}"#, true),
            (r#"{"type":"pong","id":"x","payload":{"a":121e999}}"#, true),
            (r#"{"payload":{"a":121e999},"id":"x","type":"pong"}"#, true),
            (r#"{"type":"stop","payload":1e999,"id":"1"}"#, true),
            (r#"{"payload":[1e999],"type":"ping"}"#, false),
            (r#"{"type":"ping","payload":[1e999]}"#, false),
            (r#"{"payload":[],"type":"pong","payload":[]}"#, false),
            (r#"{"payload":[],"type":"ping","payload":[]}"#, false),
            (r#"{"type":"complete","id":1}"#, false),
            (r#"{"type":"complete","id":null}"#, false),
            (r#"{"type":"complete"}"#, false),
            (r#"{"type":"complete","id":"1"} x"#, false),
            (r#"{"id":"1"}"#, false),
            (r#"["complete","1"]"#, false),
            ("", false),
        ] {
            assert_eq!(from_bytes(text).is_ok(), is_read, "{text}");
        }
    }

    #[test]
    fn test_errors_do_not_quote_values() {
        let err = from_bytes("{\n\"type\": }").err().unwrap();
        assert_eq!(err.to_string(), "invalid JSON at line 2 column 9");

        let err = from_bytes(r#"{"type":"hunter2"}"#).err().unwrap();
        assert!(!err.to_string().contains("hunter2"), "{err}");
        assert_eq!(err.kind(), json::ErrorKind::Structure);
    }

    #[test]
    fn a_client_message_is_read_in_any_order() {
        let query = r#"{"query":"{ value }","variables":{"a":[1,18446744073709551615,0.5]}}"#;
        for ty in ["subscribe", "start"] {
            for text in [
                format!(r#"{{"id":"1","type":"{ty}","payload":{query}}}"#),
                format!(r#"{{"type":"{ty}","more":[{{"type":1}}],"payload":{query},"id":"1"}}"#),
                format!(r#"{{"payload":{query},"id":"1","type":"{ty}"}}"#),
            ] {
                let (id, payload) = match from_bytes(&text) {
                    Ok(ClientMessage::Start { id, payload }) if ty == "start" => (id, payload),
                    Ok(ClientMessage::Subscribe { id, payload }) if ty != "start" => (id, payload),
                    _ => panic!("{text}"),
                };
                assert_eq!(id, "1");
                assert_eq!(payload.query, "{ value }");
                assert_eq!(
                    payload.variables,
                    Variables::from_value(value!({ "a": [1, (u64::MAX), 0.5] }))
                );
            }
        }

        let answer = |text: &str| match from_bytes(text) {
            Ok(ClientMessage::ConnectionInit { payload }) => ("init", payload),
            Ok(ClientMessage::Ping { payload }) => ("ping", payload),
            Ok(ClientMessage::Pong) => ("pong", None),
            Ok(ClientMessage::ConnectionTerminate) => ("terminate", None),
            Ok(ClientMessage::Stop { id }) => ("stop", Some(id.into())),
            Ok(ClientMessage::Complete { id }) => ("complete", Some(id.into())),
            _ => ("refused", None),
        };
        for (text, expected) in [
            (r#"{"type":"connection_init"}"#, ("init", None)),
            (
                r#"{"type":"connection_init","payload":null}"#,
                ("init", None),
            ),
            (
                r#"{"payload":{"a":1},"type":"connection_init"}"#,
                ("init", Some(value!({ "a": 1 }))),
            ),
            (
                r#"{"type":"ping","payload":[true],"id":1}"#,
                ("ping", Some(value!([true]))),
            ),
            // Nothing reads the payload of these.
            (r#"{"type":"pong","payload":{}}"#, ("pong", None)),
            (r#"{"payload":{},"type":"pong"}"#, ("pong", None)),
            (
                r#"{"type":"pong","payload":1,"payload":1}"#,
                ("refused", None),
            ),
            (
                r#"{"type":"connection_terminate","payload":1}"#,
                ("terminate", None),
            ),
            (r#"{"type":"stop","id":"a"}"#, ("stop", Some(value!("a")))),
            (
                r#"{"id":"\u0062","type":"complete"}"#,
                ("complete", Some(value!("b"))),
            ),
            // There is no such message, or something is missing or not what it has to be.
            ("{}", ("refused", None)),
            ("[]", ("refused", None)),
            (r#"["ping",null]"#, ("refused", None)),
            (r#"{"type":null}"#, ("refused", None)),
            (r#"{"type":"Ping"}"#, ("refused", None)),
            (r#"{"type":"ping","type":"ping"}"#, ("refused", None)),
            (
                r#"{"type":"ping","payload":1,"payload":1}"#,
                ("refused", None),
            ),
            (r#"{"type":"stop","id":"a","id":"a"}"#, ("refused", None)),
            (r#"{"type":"stop"}"#, ("refused", None)),
            (r#"{"type":"stop","id":1}"#, ("refused", None)),
            (r#"{"type":"start","id":"a"}"#, ("refused", None)),
            (
                r#"{"type":"start","payload":{"query":"{a}"}}"#,
                ("refused", None),
            ),
            (
                r#"{"type":"start","id":"a","payload":null}"#,
                ("refused", None),
            ),
            (
                r#"{"id":"a","payload":{"query":1},"type":"start"}"#,
                ("refused", None),
            ),
            (
                r#"{"id":"a","payload":{},"type":"start"}"#,
                ("refused", None),
            ),
        ] {
            assert_eq!(answer(text), expected, "{text}");
        }
    }

    #[test]
    fn what_the_payload_of_a_message_says_is_not_quoted() {
        for text in [
            r#"{"payload":{"query":["hunter2"]},"id":"a","type":"start"}"#,
            r#"{"payload":"hunter2","id":"a","type":"start"}"#,
            r#"{"type":"start","payload":"hunter2","id":"a"}"#,
            r#"{"type":"stop","id":["hunter2"]}"#,
        ] {
            let err = from_bytes(text).err().unwrap();
            assert!(!err.to_string().contains("hunter2"), "{err}");
            assert_eq!(err.kind(), json::ErrorKind::Structure);
        }
    }
}
