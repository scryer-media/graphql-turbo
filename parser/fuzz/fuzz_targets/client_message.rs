// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! A message of a websocket: the type, the identifier and the payload as JSON, a
//! line each. It means the same in any order.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};

use futures_util::{
    future::BoxFuture,
    stream::{self, BoxStream},
};
use graphql_turbo::{
    Data, Executor, Request, Response,
    http::{
        RequestHead, RequestOptions, WebSocketConnection, WebSocketOptions, WsCloseCode, WsClosed,
        WsFrame, WsMessage, WsTransport,
    },
    json::{self, ErrorKind},
    runtime::{FutureObj, Runtime, Spawn, SpawnError, Timer},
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

/// What a connection knows of a message, and what it answers: the value of a first message
/// or of a ping, or the request of an operation, whose answer has the id. It is the code of
/// the close frame if the message is none.
type Said = Result<(String, Vec<String>), WsCloseCode>;

type Seen = Arc<Mutex<Option<String>>>;

/// Runs nothing, and keeps what it should run.
#[derive(Clone)]
struct Asked(Seen);

impl Executor for Asked {
    async fn execute(&self, _: Request) -> Response {
        unreachable!("a connection only has streams")
    }

    fn execute_stream(
        &self,
        request: Request,
        _: Option<Arc<Data>>,
    ) -> BoxStream<'static, Response> {
        *self.0.lock().unwrap() = Some(of_request(&request));
        Box::pin(stream::empty())
    }
}

/// The socket of a client that sends these messages and goes.
struct Socket {
    messages: std::vec::IntoIter<Vec<u8>>,
    sent: Arc<Mutex<Vec<WsMessage>>>,
    /// How often it is asked for more before it goes, so that an operation ends before.
    polls: usize,
}

impl WsTransport for Socket {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        if self.messages.len() == 0 && self.polls > 0 {
            self.polls -= 1;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let message = self.messages.next();
        Poll::Ready(message.map(|message| WsFrame::Message(message.into())))
    }

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        self.sent.lock().unwrap().push(message);
        Ok(())
    }

    fn poll_flush(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        Poll::Ready(Ok(()))
    }
}

/// Lets no time pass, and has nothing to spawn.
struct Still;

impl Spawn for Still {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

impl Timer for Still {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(std::future::pending())
    }
}

/// Sends the message to a connection of the protocol, which it is the first one of or not.
fn send(text: &[u8], protocol: &str, is_first: bool) -> Said {
    let seen = Seen::default();
    let (init, ping) = (seen.clone(), seen.clone());
    let options = WebSocketOptions::default()
        .on_connection_init(move |payload| {
            *init.lock().unwrap() = Some(format!("{payload:?}"));
            async { Ok(Data::default()) }
        })
        .on_ping(move |_, payload| {
            *ping.lock().unwrap() = Some(format!("{payload:?}"));
            async { Ok(None) }
        });
    let head = RequestHead::new("GET", "", [("sec-websocket-protocol", protocol)]);
    let accepted = options.accept(&head).unwrap();
    let mut messages = vec![text.to_vec()];
    if !is_first {
        messages.insert(0, br#"{"type":"connection_init"}"#.to_vec());
    }
    let sent = Arc::default();
    let socket = Socket {
        messages: messages.into_iter(),
        sent: Arc::clone(&sent),
        polls: 8,
    };
    let mut serve = WebSocketConnection::new(Asked(seen.clone()), accepted)
        .request_options(&RequestOptions::default().max_json_values(usize::MAX))
        .serve(socket, &Runtime::new(Still, Still));
    let mut cx = Context::from_waker(Waker::noop());
    while Pin::new(&mut serve).poll(&mut cx).is_pending() {}

    let sent = std::mem::take(&mut *sent.lock().unwrap());
    let mut texts = Vec::new();
    for message in sent {
        match message {
            // The client may end the connection.
            WsMessage::Close(WsCloseCode::Normal, _) => {}
            WsMessage::Close(code, _) => return Err(code),
            message => texts.push(message.into_text().unwrap()),
        }
    }
    let said = seen.lock().unwrap().take().unwrap_or_default();
    Ok((said, texts))
}

/// What a connection that takes such a message knows of it.
fn read(text: &[u8], ty: usize) -> Said {
    let older = matches!(TYPES[ty], "start" | "stop" | "connection_terminate");
    let protocol = if older {
        "graphql-ws"
    } else {
        "graphql-transport-ws"
    };
    send(text, protocol, TYPES[ty] == "connection_init")
}

fuzz_target!(|data: &[u8]| {
    for protocol in ["graphql-ws", "graphql-transport-ws"] {
        let _ = send(data, protocol, false);
    }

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
        read(&[b"{", &members[..], b"}"].concat(), ty)
    });
    let show = || String::from_utf8_lossy(&members.join(&b","[..])).into_owned();
    for other in &all[1..] {
        assert_eq!(other.is_ok(), all[0].is_ok(), "{:?} {}", all, show());
        if let (Ok(one), Ok(other)) = (&all[0], other) {
            assert_eq!(one, other, "{}", show());
        }
    }

    // What it should say.
    let Ok((said, texts)) = &all[0] else {
        // Something is wrong with one of these.
        let is_id = serde_json::from_slice::<String>(id).is_ok_and(|id| id.len() <= 1024);
        let is_value =
            payload.is_none_or(|it| json::from_slice::<graphql_turbo::Value>(it).is_ok());
        let is_request = payload.is_some_and(|it| json::from_slice::<Request>(it).is_ok());
        let right = match ty {
            1 | 2 => is_id && is_request,
            0 | 6 => is_value && serde_json::from_slice::<Value>(id).is_ok(),
            3 | 4 => is_id,
            _ => serde_json::from_slice::<Value>(id).is_ok(),
        };
        // It is one level deeper in a message.
        let message = [b"{", &members.join(&b","[..])[..], b"}"].concat();
        let is_too_deep = json::from_slice::<graphql_turbo::Value>(&message)
            .is_err_and(|err| err.kind() == ErrorKind::TooDeep);
        assert!(!right || is_too_deep, "{all:?} {}", show());
        return;
    };
    if let 1 | 2 = ty {
        let request = json::from_slice::<Request>(payload.unwrap()).unwrap();
        let id = serde_json::from_slice::<String>(id).unwrap();
        assert_eq!(*said, of_request(&request));
        let answer = serde_json::from_str::<Value>(texts.last().unwrap()).unwrap();
        assert_eq!(answer["id"], id);
    }
});
