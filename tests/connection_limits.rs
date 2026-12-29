// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the operations of one WebSocket connection have together while they run. Nothing
//! here waits for time: a field waits until its test opens the gate it stands at.

#![cfg(feature = "resolvers")]

use std::{
    collections::{HashMap, HashSet},
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as Task, Poll, Wake, Waker},
};

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::{Stream, StreamExt, stream, stream::BoxStream};
use graphql_turbo::{
    http::{WebSocketOptions, WebSocketProtocols, WsMessage},
    *,
};

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

/// Fields wait at a gate, which has a number, until it is open.
#[derive(Clone, Default)]
struct Gates(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    open: HashSet<i32>,
    /// How many came to each gate.
    came: HashMap<i32, usize>,
    wakers: Vec<Waker>,
}

impl Gates {
    async fn pass(&self, gate: i32) {
        *self.0.lock().unwrap().came.entry(gate).or_default() += 1;
        poll_fn(|cx| {
            let mut state = self.0.lock().unwrap();
            if state.open.contains(&gate) {
                return Poll::Ready(());
            }
            state.wakers.push(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }

    fn open(&self, gate: i32) {
        let wakers = {
            let mut state = self.0.lock().unwrap();
            state.open.insert(gate);
            std::mem::take(&mut state.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    fn came(&self, gate: i32) -> usize {
        let state = self.0.lock().unwrap();
        state.came.get(&gate).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Enum)]
enum Then {
    Value,
    Error,
    Panic,
}

struct Row {
    gate: i32,
    then: Then,
}

#[Object]
impl Row {
    async fn wait(&self, ctx: &Context<'_>) -> Result<i32> {
        ctx.data_unchecked::<Gates>().pass(self.gate).await;
        match self.then {
            Then::Value => Ok(1),
            Then::Error => Err("of a test".into()),
            Then::Panic => panic!("of a test"),
        }
    }
}

struct Answer;

#[Object]
impl Answer {
    async fn rows(
        &self,
        gate: i32,
        #[graphql(default = 100)] len: usize,
        #[graphql(default_with = "Then::Value")] then: Then,
    ) -> Vec<Row> {
        (0..len).map(|_| Row { gate, then }).collect()
    }

    async fn text(&self, len: usize) -> String {
        "x".repeat(len)
    }

    async fn wait(&self, ctx: &Context<'_>, gate: i32) -> i32 {
        ctx.data_unchecked::<Gates>().pass(gate).await;
        1
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn events(&self) -> impl Stream<Item = Answer> {
        stream::iter([Answer]).chain(stream::pending())
    }
}

/// Whether the task of the connection is to run again.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

const NONE: [i32; 0] = [];

struct Connection {
    protocol: WebSocketProtocols,
    gates: Gates,
    send: UnboundedSender<String>,
    messages: BoxStream<'static, WsMessage>,
}

const PROTOCOLS: [WebSocketProtocols; 2] = [
    WebSocketProtocols::GraphqlTransportWs,
    WebSocketProtocols::GraphqlWs,
];

/// 100 fields and items may wait, 4,000 bytes may be in responses, and there may be 10
/// operations.
fn connect(protocol: WebSocketProtocols) -> Connection {
    let gates = Gates::default();
    let schema = Schema::build(Answer, EmptyMutation, Subscription)
        .limit_waiting(100)
        .limit_response_bytes(4_000)
        .data(gates.clone())
        .finish()
        .unwrap();
    let (send, receive) = unbounded::<String>();
    let socket = Socket::new(schema, receive, protocol)
        .options(&WebSocketOptions::default().max_operations(10));
    let mut connection = Connection {
        protocol,
        gates,
        send,
        messages: socket.boxed(),
    };
    connection.say(r#"{"type":"connection_init"}"#);
    assert_eq!(
        connection.next(),
        Some(r#"{"type":"connection_ack"}"#.into())
    );
    connection
}

impl Connection {
    fn say(&self, message: &str) {
        self.send.unbounded_send(message.to_string()).unwrap();
    }

    /// The next message, or none if there is none now.
    fn next(&mut self) -> Option<String> {
        let woken = Arc::<Woken>::default();
        let waker = Waker::from(woken.clone());
        loop {
            let polled = self.messages.poll_next_unpin(&mut Task::from_waker(&waker));
            if let Poll::Ready(message) = polled {
                return Some(message.unwrap().into_text().unwrap());
            }
            if !woken.0.swap(false, Ordering::Relaxed) {
                return None;
            }
        }
    }

    /// Which operations have a response now, without those that then end.
    fn answered(&mut self) -> Vec<i32> {
        let mut ids = Vec::new();
        while let Some(message) = self.next() {
            let is_next = message.starts_with(r#"{"type":"next""#)
                || message.starts_with(r#"{"type":"data""#);
            if is_next {
                let id = message.split('"').nth(7).unwrap();
                ids.push(id.parse().unwrap());
            }
        }
        ids
    }

    fn start(&self, id: i32, query: &str) {
        let start = match self.protocol {
            WebSocketProtocols::GraphqlTransportWs => "subscribe",
            WebSocketProtocols::GraphqlWs => "start",
        };
        self.say(&format!(
            r#"{{"type":"{start}","id":"{id}","payload":{{"query":"{query}"}}}}"#
        ));
    }

    fn stop(&self, id: i32) {
        let stop = match self.protocol {
            WebSocketProtocols::GraphqlTransportWs => "complete",
            WebSocketProtocols::GraphqlWs => "stop",
        };
        self.say(&format!(r#"{{"type":"{stop}","id":"{id}"}}"#));
    }
}

/// The same as a query, and as the event of a subscription.
fn each_way(run: impl Fn(Connection, &dyn Fn(&str) -> String)) {
    for protocol in PROTOCOLS {
        run(connect(protocol), &|fields| format!("{{ {fields} }}"));
        run(connect(protocol), &|fields| {
            format!("subscription {{ events {{ {fields} }} }}")
        });
    }
}

/// The first may have all that wait, and each other one has its part of the limit once more:
/// a tenth, as there may be ten.
#[test]
fn what_waits_is_bounded_for_all_operations() {
    each_way(|mut connection, query| {
        for id in 0..10 {
            connection.start(id, &query(&format!("rows(gate: {id}) {{ wait }}")));
        }
        assert_eq!(connection.answered(), NONE);
        let came: Vec<_> = (0..10).map(|gate| connection.gates.came(gate)).collect();
        assert_eq!(came, [100, 10, 10, 10, 10, 10, 10, 10, 10, 10]);
    });
}

/// One that waits for ever with all there is does not keep another one from its end.
#[test]
fn others_go_on_beside_one_that_never_does() {
    each_way(|mut connection, query| {
        connection.start(1, &query("rows(gate: 1) { wait }"));
        connection.start(2, &query("rows(gate: 2, len: 95) { wait }"));
        assert_eq!(connection.answered(), NONE);
        assert_eq!(connection.gates.came(2), 10);
        connection.gates.open(2);
        assert_eq!(connection.answered(), [2]);
        assert_eq!(connection.gates.came(2), 95);
        assert_eq!(connection.gates.came(1), 100);
        connection.gates.open(1);
        assert_eq!(connection.answered(), [1]);
    });
}

/// Whatever becomes of an operation, the next one may have all again.
#[test]
fn an_operation_that_ends_gives_all_back() {
    each_way(|mut connection, query| {
        let mut gate = 0;
        for round in 0..200 {
            let then = match round % 4 {
                0 => "VALUE",
                1 => "ERROR",
                // Few, as each prints its message.
                2 if round < 8 => "PANIC",
                _ => "VALUE",
            };
            gate += 1;
            let rows = format!("rows(gate: {gate}, then: {then}) {{ wait }}");
            connection.start(1, &query(&rows));
            assert_eq!(connection.answered(), NONE);
            assert_eq!(connection.gates.came(gate), 100, "{round}");
            match round % 4 {
                0 | 1 => {
                    connection.gates.open(gate);
                    assert_eq!(connection.answered(), [1]);
                }
                2 if round < 8 => {
                    connection.gates.open(gate);
                    assert!(catch_unwind(AssertUnwindSafe(|| connection.next())).is_err());
                }
                _ => {}
            }
            connection.stop(1);
            assert_eq!(connection.answered(), NONE);
        }
    });
}

/// The second takes the responses to the limit, so it goes on alone until its own is there.
/// The connection itself goes on.
#[test]
fn responses_that_wait_are_bounded_for_all_operations() {
    each_way(|mut connection, query| {
        connection.start(1, &query("text(len: 2500) wait(gate: 1)"));
        connection.start(2, &query("text(len: 2500) wait(gate: 2)"));
        connection.start(3, &query("text(len: 2500) wait(gate: 3)"));
        connection.start(4, "{ text(len: 1) }");
        assert_eq!(connection.answered(), NONE);
        let came = |connection: &Connection| [1, 2, 3].map(|gate| connection.gates.came(gate));
        assert_eq!(came(&connection), [1, 1, 0]);
        connection.gates.open(1);
        assert_eq!(connection.answered(), NONE);
        if connection.protocol == WebSocketProtocols::GraphqlTransportWs {
            connection.say(r#"{"type":"ping"}"#);
            assert_eq!(connection.next(), Some(r#"{"type":"pong"}"#.into()));
        }

        connection.gates.open(2);
        // The first one before the others, as its answer had begun.
        assert_eq!(connection.answered(), [2, 1, 4]);
        assert_eq!(came(&connection), [1, 1, 1]);
        connection.gates.open(3);
        assert_eq!(connection.answered(), [3]);
    });
}

/// The client can end the one that the others wait for.
#[test]
fn the_others_go_on_after_one_that_is_ended() {
    each_way(|mut connection, query| {
        connection.start(1, &query("text(len: 2500) wait(gate: 1)"));
        connection.start(2, &query("text(len: 2500) wait(gate: 2)"));
        connection.start(3, "{ text(len: 1) }");
        assert_eq!(connection.answered(), NONE);
        connection.stop(2);
        assert_eq!(connection.answered(), [3]);
        connection.gates.open(1);
        assert_eq!(connection.answered(), [1]);
    });
}

/// Nothing is held back below the limits, also if all of them wait.
#[test]
fn nothing_waits_for_others_below_the_limits() {
    each_way(|mut connection, query| {
        for id in 0..10 {
            let fields = format!("text(len: 10) rows(gate: {id}, len: 10) {{ wait }}");
            connection.start(id, &query(&fields));
        }
        assert_eq!(connection.answered(), NONE);
        for gate in (0..10).rev() {
            assert_eq!(connection.gates.came(gate), 10);
            connection.gates.open(gate);
            assert_eq!(connection.answered(), [gate]);
        }
    });
}
