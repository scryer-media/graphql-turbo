// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! A message of a websocket: the type, the identifier and the payload as JSON, a
//! line each. It means the same in any order.

use graphql_turbo::{
    Request,
    http::ClientMessage,
    json::{self, ErrorKind},
};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

const TYPES: [&str; 8] = [
    "connection_init",
    "start",
    "subscribe",
    "stop",
    "complete",
    "connection_terminate",
    "ping",
    "pong",
];

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn of_request(request: &Request) -> String {
    format!(
        "{:?} {:?} {} {:?}",
        request.query,
        request.operation_name,
        json::to_string(&request.variables).unwrap(),
        request.extensions
    )
}

/// All that a message says.
fn read(text: &[u8]) -> Result<(usize, String), ErrorKind> {
    let message = ClientMessage::from_bytes(text).map_err(|err| err.kind())?;
    let payload = |payload: Option<graphql_turbo::Value>| format!("{payload:?}");
    Ok(match message {
        ClientMessage::ConnectionInit { payload: it } => (0, payload(it)),
        ClientMessage::Start { id, payload } => (1, id + &of_request(&payload)),
        ClientMessage::Subscribe { id, payload } => (2, id + &of_request(&payload)),
        ClientMessage::Stop { id } => (3, id),
        ClientMessage::Complete { id } => (4, id),
        ClientMessage::ConnectionTerminate => (5, String::new()),
        ClientMessage::Ping { payload: it } => (6, payload(it)),
        ClientMessage::Pong { payload: it } => (7, payload(it)),
    })
}

fuzz_target!(|data: &[u8]| {
    let _ = read(data);

    let [ty, data @ ..] = data else {
        return;
    };
    // That it is UTF-8 is asked of the whole message, and not here of its parts.
    if std::str::from_utf8(data).is_err() {
        return;
    }
    let ty = usize::from(*ty) % TYPES.len();
    let mut parts = data.splitn(2, |byte| *byte == b'\n');
    let id = parts.next().unwrap_or_default();
    // One value each, so that nothing else gets in between.
    if serde_json::from_slice::<serde::de::IgnoredAny>(id).is_err() {
        return;
    }
    let payload = parts.next();
    if payload.is_some_and(|it| serde_json::from_slice::<serde::de::IgnoredAny>(it).is_err()) {
        return;
    }

    let members = [
        format!("\"type\":\"{}\"", TYPES[ty]).into_bytes(),
        [b"\"id\":", id].concat(),
        payload.map_or_else(
            || b"\"more\":1".to_vec(),
            |it| [b"\"payload\":", it].concat(),
        ),
    ];
    let all = ORDERS.map(|order| {
        let members = order.map(|at| &members[at][..]).join(&b","[..]);
        read(&[b"{", &members[..], b"}"].concat())
    });
    let show = || String::from_utf8_lossy(&members.join(&b","[..])).into_owned();
    for other in &all[1..] {
        assert_eq!(other.is_ok(), all[0].is_ok(), "{:?} {}", all, show());
        if let (Ok(one), Ok(other)) = (&all[0], other) {
            assert_eq!(one, other, "{}", show());
        }
    }

    // What it should say.
    let Ok((found, said)) = &all[0] else {
        // Something is wrong with one of these.
        let is_id = serde_json::from_slice::<String>(id).is_ok();
        let is_value =
            payload.is_none_or(|it| json::from_slice::<graphql_turbo::Value>(it).is_ok());
        let is_request = payload.is_some_and(|it| json::from_slice::<Request>(it).is_ok());
        let right = match ty {
            1 | 2 => is_id && is_request,
            0 | 6 => is_value && serde_json::from_slice::<Value>(id).is_ok(),
            3 | 4 => is_id,
            _ => serde_json::from_slice::<Value>(id).is_ok(),
        };
        assert!(
            !right || all.contains(&Err(ErrorKind::TooDeep)),
            "{all:?} {}",
            show()
        );
        return;
    };
    assert_eq!(*found, ty);
    match ty {
        1 | 2 => {
            let request = json::from_slice::<Request>(payload.unwrap()).unwrap();
            let id = serde_json::from_slice::<String>(id).unwrap();
            assert_eq!(*said, id + &of_request(&request));
        }
        3 | 4 => assert_eq!(*said, serde_json::from_slice::<String>(id).unwrap()),
        _ => {}
    }
});
