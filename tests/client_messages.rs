// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A message means the same whichever of its members comes first.
#![cfg(feature = "resolvers")]

use graphql_turbo::{Request, http::ClientMessage, value};

fn read(text: &str) -> Option<(String, Request)> {
    match ClientMessage::from_bytes(text) {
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
            let (id, request) = read(&text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(id, "1");
            assert_eq!(request.query, "{ a }");
            assert_eq!(request.operation_name.as_deref(), Some("a"));
            assert_eq!(
                graphql_turbo::to_value(&request.variables).unwrap(),
                value!({ "n": 18446744073709551615u64, "f": 1.5, "l": [null, -1] })
            );
            assert_eq!(request.extensions["x"], value!({ "y": true }));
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
            .map(|text| read(text).is_none())
            .collect();
        assert_eq!(read, [true; 6], "{}", &payload[..payload.len().min(60)]);
    }
    for ty in ["null", "1", "[]", r#""other""#, r#""Start""#, r#""""#] {
        for text in orders(ty, r#"{"query":"{ a }"}"#) {
            assert!(ClientMessage::from_bytes(&text).is_err(), "{text}");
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
        assert_eq!(ClientMessage::from_bytes(text).is_ok(), is_read, "{text}");
    }
}
