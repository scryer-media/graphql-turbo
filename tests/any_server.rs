// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![cfg(feature = "tokio")]

//! What all integrations have in common, with a server that is only in memory.

use std::{
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker, ready},
    time::Duration,
};

use bytes::Bytes;
use futures_channel::mpsc;
use futures_util::{
    FutureExt, Sink, SinkExt, Stream, StreamExt,
    stream::{self, BoxStream},
    task::AtomicWaker,
};
use graphql_turbo::{
    Data, EmptyMutation, EmptySubscription, Executor, LimitMode, Object, ParseRequestError, Schema,
    Subscription, Value,
    http::{
        AcceptedWebSocket, DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL,
        DEFAULT_WRITE_TIMEOUT, HttpResponse, IncomingRequest, MAX_PIECE_SIZE, MessageTransport,
        MultipartResponseOptions, OriginPolicy, RefusedBody, RequestBody, RequestHead,
        RequestOptions, ResponseBody, Shutdown, Version, WebSocketConnection, WebSocketHandle,
        WebSocketOptions, WebSocketProtocols, WebSocketRefusal, WsCloseCode, WsClosed, WsFrame,
        WsMessage, WsPart, WsTransport,
    },
    runtime::{FutureObj, Runtime, Spawn, SpawnError, TokioTimer},
};
use tokio::{sync::oneshot, task::JoinHandle, time::Instant};

const PROTOCOLS: [WebSocketProtocols; 2] = [
    WebSocketProtocols::GraphqlTransportWs,
    WebSocketProtocols::GraphqlWs,
];
const INIT: &str = r#"{"type":"connection_init"}"#;
const ACK: &str = r#"{"type":"connection_ack"}"#;

struct User(&'static str);
struct Session(String);

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn who(&self, ctx: &graphql_turbo::Context<'_>) -> String {
        let user = ctx.data_opt::<User>().map_or("nobody", |user| user.0);
        let session = ctx.data_opt::<Session>().map_or("-", |session| &session.0);
        format!("{user} {session}")
    }
}

/// What the long event is made of.
const LONG: &str = "x";

/// Counts the subscriptions that run.
struct Silent(Arc<AtomicUsize>);

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[Subscription]
impl Silent {
    async fn silent(&self) -> impl Stream<Item = i32> + use<> {
        self.run(stream::pending())
    }

    /// One event that is sent in several pieces.
    async fn long(&self) -> impl Stream<Item = String> + use<> {
        self.run(stream::iter([LONG.repeat(40 * 1024)]).chain(stream::pending()))
    }

    /// Two events, each after 20 seconds.
    async fn slow(&self) -> impl Stream<Item = i32> + use<> {
        let events = stream::iter(0..2).then(|event| async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            event
        });
        self.run(events.chain(stream::pending()))
    }

    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(0..2)
    }
}

impl Silent {
    fn run<S: Stream>(&self, events: S) -> impl Stream<Item = S::Item> + use<S> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let running = Running(self.0.clone());
        events.map(move |event| {
            let _ = &running;
            event
        })
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

/// Whether the socket takes messages.
#[derive(Default)]
struct Gate {
    is_shut: AtomicBool,
    waker: AtomicWaker,
}

impl Gate {
    fn shut(&self) {
        self.is_shut.store(true, Ordering::SeqCst);
    }

    /// The client takes some of the message, and not all of it.
    fn take_some(&self) {
        self.waker.wake();
    }

    fn open(&self) {
        self.is_shut.store(false, Ordering::SeqCst);
        self.waker.wake();
    }
}

struct Socket {
    frames: mpsc::UnboundedReceiver<WsFrame>,
    read: Arc<AtomicUsize>,
    sent: mpsc::UnboundedSender<WsMessage>,
    gate: Arc<Gate>,
    takes_parts: bool,
}

impl WsTransport for Socket {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        self.frames.poll_next_unpin(cx).map(|frame| {
            self.read.fetch_add(1, Ordering::SeqCst);
            frame
        })
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.gate.waker.register(cx.waker());
        if self.gate.is_shut.load(Ordering::SeqCst) {
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        self.sent.unbounded_send(message).map_err(|_| WsClosed)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.poll_ready(cx)
    }

    fn takes_parts(&self) -> bool {
        self.takes_parts
    }
}

/// The other end of a connection.
struct Client {
    frames: mpsc::UnboundedSender<WsFrame>,
    read: Arc<AtomicUsize>,
    received: mpsc::UnboundedReceiver<WsMessage>,
    gate: Arc<Gate>,
    server: JoinHandle<()>,
}

impl Client {
    fn connect(connection: WebSocketConnection) -> Self {
        Self::connect_to(connection, true)
    }

    fn connect_to(connection: WebSocketConnection, takes_parts: bool) -> Self {
        let (frames, sent_frames) = mpsc::unbounded();
        let (sent, received) = mpsc::unbounded();
        let read = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Gate::default());
        let socket = Socket {
            frames: sent_frames,
            read: read.clone(),
            sent,
            gate: gate.clone(),
            takes_parts,
        };
        let server = tokio::spawn(connection.serve(socket, &Runtime::tokio()));
        Self {
            frames,
            read,
            received,
            gate,
            server,
        }
    }

    fn frame(&self, frame: WsFrame) {
        self.frames.unbounded_send(frame).unwrap();
    }

    fn send(&self, message: &str) {
        self.frame(WsFrame::Message(message.to_owned().into()));
    }

    async fn next(&mut self) -> WsMessage {
        self.received.next().await.expect("the connection ended")
    }

    async fn text(&mut self) -> String {
        self.next().await.into_text().unwrap()
    }

    /// The connection is closed with this, and is over then.
    async fn is_closed(mut self, code: WsCloseCode, reason: &str) {
        let expected = WsMessage::Close(code, reason.to_owned());
        assert_eq!(self.received.next().await, Some(expected));
        assert_eq!(self.received.next().await, None);
        self.server.await.unwrap();
    }
}

/// A connection that was accepted with the default options.
fn connection(executor: impl Executor, protocol: WebSocketProtocols) -> WebSocketConnection {
    connection_with(executor, protocol, &WebSocketOptions::default())
}

fn connection_with(
    executor: impl Executor,
    protocol: WebSocketProtocols,
    options: &WebSocketOptions,
) -> WebSocketConnection {
    WebSocketConnection::new(executor, accepted(protocol, options))
}

fn accepted(protocol: WebSocketProtocols, options: &WebSocketOptions) -> AcceptedWebSocket {
    let name = protocol.sec_websocket_protocol();
    let head = head("GET", "", [("sec-websocket-protocol", name)]);
    options.accept(&head).unwrap()
}

fn subscribe(protocol: WebSocketProtocols, id: usize, query: &str) -> String {
    let kind = match protocol {
        WebSocketProtocols::GraphqlTransportWs => "subscribe",
        WebSocketProtocols::GraphqlWs => "start",
    };
    format!(r#"{{"type":"{kind}","id":"{id}","payload":{{"query":"{query}"}}}}"#)
}

fn padded(length: usize) -> String {
    format!("{INIT:<length$}")
}

fn parts(message: &str, at: usize) -> [WsFrame; 2] {
    let (first, last) = message.split_at(at);
    [(first, false), (last, true)].map(|(part, is_last)| WsFrame::Part {
        bytes: part.to_owned().into(),
        is_last,
    })
}

#[tokio::test(start_paused = true)]
async fn a_message_has_a_limit_in_one_frame_and_in_several() {
    let options = RequestOptions::default().max_json_size(100);
    for protocol in PROTOCOLS {
        let connect = || Client::connect(connection(schema(), protocol).request_options(&options));
        for (length, is_taken) in [(100, true), (101, false)] {
            let message = padded(length);
            let whole = vec![WsFrame::Message(message.clone().into())];
            for frames in [whole, parts(&message, 60).into(), parts(&message, 0).into()] {
                let mut client = connect();
                frames.into_iter().for_each(|frame| client.frame(frame));
                if is_taken {
                    assert_eq!(client.text().await, ACK);
                } else {
                    let reason = "The message is too large";
                    client.is_closed(WsCloseCode::TooLarge, reason).await;
                }
            }
        }
        // The first part says it already.
        let client = connect();
        client.frame(parts(&padded(102), 101)[0].clone());
        let reason = "The message is too large";
        client.is_closed(WsCloseCode::TooLarge, reason).await;
        // A server can have a limit of its own.
        let client = connect();
        client.frame(WsFrame::TooLarge);
        client.is_closed(WsCloseCode::TooLarge, reason).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_parts_of_one_message_are_not_in_the_next() {
    let mut client = Client::connect(connection(schema(), WebSocketProtocols::GraphqlTransportWs));
    for message in [INIT, r#"{"type":"ping"}"#] {
        parts(message, 5)
            .into_iter()
            .for_each(|part| client.frame(part));
    }
    assert_eq!(client.text().await, ACK);
    assert_eq!(client.text().await, r#"{"type":"pong"}"#);
}

#[tokio::test(start_paused = true)]
async fn control_frames_are_answered() {
    for protocol in PROTOCOLS {
        let mut client = Client::connect(connection(schema(), protocol));
        client.frame(WsFrame::Ping("a".into()));
        assert_eq!(client.next().await, WsMessage::Pong("a".into()));
        client.frame(WsFrame::Close);
        client.is_closed(WsCloseCode::Normal, "").await;
    }
}

/// A client may send all that it wants at once. Nothing waits then for the ping of the
/// server, which is the only thing that happens later.
#[tokio::test(start_paused = true)]
async fn many_messages_at_once_are_read_without_a_pause() {
    const OPERATIONS: usize = 1_000;
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    let options = WebSocketOptions::default().max_operations(OPERATIONS);
    for protocol in PROTOCOLS {
        let connection = connection_with(schema.clone(), protocol, &options);
        let mut client = Client::connect(connection);
        let start = Instant::now();
        client.send(INIT);
        for id in 1..OPERATIONS {
            client.send(&subscribe(protocol, id, "subscription { silent }"));
        }
        client.send(&subscribe(protocol, OPERATIONS, "{ value }"));
        assert_eq!(client.text().await, ACK);
        while !client.text().await.contains(r#""data":{"value":1}"#) {}
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(running.load(Ordering::SeqCst), OPERATIONS - 1);

        // All of it ends with the connection.
        client.frames.close_channel();
        client.server.await.unwrap();
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}

/// A message of more than a piece goes out as frames, and only once the one before is out.
#[tokio::test(start_paused = true)]
async fn a_long_message_goes_out_in_parts() {
    const PING: &str = r#"{"type":"ping","payload":"#;
    // What the answer has beside the text.
    let around = r#"{"type":"pong","payload":""}"#.len();
    let options = WebSocketOptions::default().on_ping(|_, payload| async { Ok(payload) });
    for (length, lengths) in [
        (MAX_PIECE_SIZE, vec![]),
        (MAX_PIECE_SIZE + 1, vec![MAX_PIECE_SIZE, 1]),
        (MAX_PIECE_SIZE * 2, vec![MAX_PIECE_SIZE; 2]),
        (
            MAX_PIECE_SIZE * 2 + 5,
            vec![MAX_PIECE_SIZE, MAX_PIECE_SIZE, 5],
        ),
    ] {
        // The characters have two bytes, so that a part can end within one.
        let text = "é".repeat((length - around) / 2) + &"x".repeat((length - around) % 2);
        let answer = format!(r#"{{"type":"pong","payload":"{text}"}}"#);
        assert_eq!(answer.len(), length);
        for takes_parts in [true, false] {
            let connection =
                connection_with(schema(), WebSocketProtocols::GraphqlTransportWs, &options);
            let mut client = Client::connect_to(connection, takes_parts);
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            client.send(&format!(r#"{PING}"{text}"}}"#));
            client.frame(WsFrame::Ping("after".into()));
            if lengths.is_empty() || !takes_parts {
                assert_eq!(client.text().await, answer);
            } else {
                let mut sent = Vec::new();
                for (index, length) in lengths.iter().enumerate() {
                    let WsMessage::Part { bytes, place } = client.next().await else {
                        panic!("a whole message");
                    };
                    assert_eq!(bytes.len(), *length);
                    let expected = match index {
                        0 => WsPart::First,
                        index if index + 1 == lengths.len() => WsPart::Last,
                        _ => WsPart::Middle,
                    };
                    assert_eq!(place, expected);
                    sent.extend_from_slice(&bytes);
                }
                assert_eq!(sent, answer.as_bytes());
            }
            assert_eq!(client.next().await, WsMessage::Pong("after".into()));
        }
    }
}

/// A client that takes no answers cannot send more either.
#[tokio::test(start_paused = true)]
async fn nothing_is_read_while_a_message_waits() {
    let options = WebSocketOptions::default()
        .keepalive_interval(None)
        .write_timeout(None);
    for protocol in PROTOCOLS {
        let connection = connection_with(schema(), protocol, &options);
        let mut client = Client::connect(connection);
        client.gate.shut();
        client.send(INIT);
        for id in 0..10 {
            client.send(&subscribe(protocol, id, "{ value }"));
        }
        // The clock only goes on when nothing else is left to do.
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        assert_eq!(client.read.load(Ordering::SeqCst), 1);
        assert!(client.received.try_recv().is_err());

        client.gate.open();
        assert_eq!(client.text().await, ACK);
        let mut answers = 0;
        while answers < 10 {
            answers += usize::from(client.text().await.contains(r#""data":{"value":1}"#));
        }
    }
}

/// The server answers ping frames itself here. A client that does not take the answers is let
/// go like one that takes no message, and one that takes them slowly stays.
#[tokio::test(start_paused = true)]
async fn nothing_is_read_while_an_answer_of_the_server_waits() {
    const PINGS: usize = 1_000;
    let timeout = Duration::from_secs(5);
    for keepalive in [None, Some(DEFAULT_KEEPALIVE_INTERVAL)] {
        let options = WebSocketOptions::default()
            .keepalive_interval(keepalive)
            .write_timeout(timeout);
        for (protocol, is_slow) in PROTOCOLS
            .into_iter()
            .flat_map(|it| [(it, false), (it, true)])
        {
            let connection = connection_with(schema(), protocol, &options);
            let mut client = Client::connect(connection);
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let read = client.read.load(Ordering::SeqCst);

            client.gate.shut();
            let start = Instant::now();
            for _ in 0..PINGS {
                client.frame(WsFrame::Alive);
            }
            tokio::time::sleep(timeout / 2).await;
            assert_eq!(client.read.load(Ordering::SeqCst), read + 1);
            if is_slow {
                client.gate.take_some();
                for _ in 0..20 {
                    tokio::time::sleep(timeout * 9 / 10).await;
                    client.gate.take_some();
                }
                tokio::task::yield_now().await;
                assert_eq!(client.read.load(Ordering::SeqCst), read + 1);
                client.gate.open();
                client.send(&subscribe(protocol, 1, "{ value }"));
                // The server may ask first whether the client is there.
                while !(client.next().await.into_text())
                    .is_some_and(|text| text.contains(r#""data":{"value":1}"#))
                {}
                assert_eq!(client.read.load(Ordering::SeqCst), read + PINGS + 1);
            } else {
                client.server.await.unwrap();
                assert_eq!(start.elapsed(), timeout);
                assert_eq!(client.read.load(Ordering::SeqCst), read + 1);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_connection_ends_when_the_client_takes_no_message() {
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    for protocol in PROTOCOLS {
        let mut client = Client::connect(connection(schema.clone(), protocol));
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        client.send(&subscribe(protocol, 1, "subscription { silent }"));
        client.received.close();
        client.send(&subscribe(protocol, 2, "{ value }"));
        client.server.await.unwrap();
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}

/// What the client sends meanwhile does not keep the connection.
#[tokio::test(start_paused = true)]
async fn a_connection_ends_when_a_message_waits_for_too_long() {
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    for set in [None, Some(Duration::from_secs(5))] {
        let timeout = set.unwrap_or(DEFAULT_WRITE_TIMEOUT);
        let options = WebSocketOptions::default().keepalive_interval(None);
        let options = match set {
            Some(set) => options.write_timeout(set),
            None => options,
        };
        for protocol in PROTOCOLS {
            let connection = connection_with(schema.clone(), protocol, &options);
            let mut client = Client::connect(connection);
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            client.send(&subscribe(protocol, 1, "subscription { silent }"));
            client.send(&subscribe(protocol, 2, "{ value }"));
            assert!(client.text().await.contains(r#""data":{"value":1}"#));
            assert_eq!(running.load(Ordering::SeqCst), 1);
            // Time only passes when nothing is left to do, so nothing waits now.
            tokio::time::sleep(timeout * 10).await;
            assert!(!client.server.is_finished());

            client.gate.shut();
            let start = Instant::now();
            client.send(&subscribe(protocol, 3, "{ value }"));
            for _ in 0..4 {
                tokio::time::sleep(timeout / 5).await;
                client.send(&subscribe(protocol, 4, "{ value }"));
                assert!(!client.server.is_finished());
            }
            client.server.await.unwrap();
            assert_eq!(start.elapsed(), timeout);
            assert_eq!(running.load(Ordering::SeqCst), 0);
        }
    }
}

/// A slow client is not one that is gone, also if it said nothing in that time.
#[tokio::test(start_paused = true)]
async fn a_client_that_takes_a_message_slowly_stays() {
    let timeout = DEFAULT_WRITE_TIMEOUT;
    for protocol in PROTOCOLS {
        let mut client = Client::connect(connection(schema(), protocol));
        client.gate.shut();
        client.send(INIT);
        for _ in 0..100 {
            tokio::time::sleep(timeout * 9 / 10).await;
            client.gate.take_some();
        }
        tokio::task::yield_now().await;
        assert!(!client.server.is_finished());
        client.gate.open();
        assert_eq!(client.text().await, ACK);
        client.send(&subscribe(protocol, 1, "{ value }"));
        // The server may ask first whether the client is there.
        while !(client.next().await.into_text())
            .is_some_and(|text| text.contains(r#""data":{"value":1}"#))
        {}

        // It takes some of the next one, and then no more.
        client.gate.shut();
        client.send(&subscribe(protocol, 2, "{ value }"));
        tokio::time::sleep(timeout / 2).await;
        client.gate.take_some();
        let start = Instant::now();
        client.server.await.unwrap();
        assert!((timeout..timeout * 2).contains(&start.elapsed()));
    }
}

/// A client that took a message after a long time gets the time to say something, whether or
/// not there is a limit for how long it can take nothing.
#[tokio::test(start_paused = true)]
async fn a_client_that_took_a_message_late_is_not_silent() {
    let interval = DEFAULT_KEEPALIVE_INTERVAL;
    for timeout in [None, Some(interval * 20)] {
        for protocol in PROTOCOLS {
            let options = WebSocketOptions::default().write_timeout(timeout);
            let connection = connection_with(schema(), protocol, &options);
            let mut client = Client::connect(connection);
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            // The last question before the server gives up is what waits.
            tokio::time::sleep(interval - Duration::from_secs(1)).await;
            client.gate.shut();
            tokio::time::sleep(interval * 10).await;
            client.gate.open();
            tokio::time::sleep(Duration::from_secs(1)).await;
            client.send(&subscribe(protocol, 1, "{ value }"));
            loop {
                match client.next().await {
                    WsMessage::Text(text) if text.contains(r#""data":{"value":1}"#) => break,
                    message => assert!(!matches!(message, WsMessage::Close(..)), "{message:?}"),
                }
            }
        }
    }
}

/// What a client says is not in the error for it.
#[test]
fn a_protocol_that_is_not_known_is_not_in_the_error() {
    let name = format!("graphql-ws\n{}", "hunter2".repeat(10_000));
    let error = name.parse::<WebSocketProtocols>().unwrap_err();
    let text = format!("{error:?}");
    assert!(text.len() < 200 && !text.contains("hunter2"), "{text:.200}");
    for protocol in PROTOCOLS {
        let name = protocol.sec_websocket_protocol();
        assert_eq!(name.parse(), Ok(protocol));
        assert!(error.to_string().contains(name), "{error}");
    }
}

/// How many operations there are is up to the mode: that of the connection, or else that
/// of the schema.
#[tokio::test(start_paused = true)]
async fn the_limit_of_operations_goes_by_the_mode() {
    use LimitMode::{SafeMax, Strict};
    for (schema_mode, connection_mode, set, expected) in [
        (Strict, None, None, 200),
        (Strict, None, Some(3), 3),
        (Strict, None, Some(300), 300),
        (SafeMax, None, None, 10_000),
        (SafeMax, None, Some(3), 10_000),
        (SafeMax, None, Some(10_010), 10_010),
        (SafeMax, Some(Strict), None, 200),
        (Strict, Some(SafeMax), Some(3), 10_000),
    ] {
        let running = Arc::new(AtomicUsize::new(0));
        let schema = Schema::build(Query, EmptyMutation, Silent(running.clone()))
            .limit_mode(schema_mode)
            .finish()
            .unwrap();
        for protocol in PROTOCOLS {
            let mut options = WebSocketOptions::default();
            if let Some(set) = set {
                options = options.max_operations(set);
            }
            let mut data = Data::default();
            if let Some(mode) = connection_mode {
                data.insert(mode);
            }
            let connection =
                connection_with(schema.clone(), protocol, &options).connection_data(data);
            let mut client = Client::connect(connection);
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            for id in 0..=expected {
                client.send(&subscribe(protocol, id, "subscription { silent }"));
            }
            let refused = loop {
                let text = client.text().await;
                if !text.contains(r#""type":"ka""#) {
                    break text;
                }
            };
            assert!(
                refused.contains(&format!(r#""id":"{expected}""#)),
                "{refused}"
            );
            assert!(
                refused.contains(r#""code":"TOO_MANY_OPERATIONS""#),
                "{refused}"
            );
            assert!(
                refused.contains(&format!(r#""limit":{expected}"#)),
                "{refused}"
            );
            assert_eq!(running.load(Ordering::SeqCst), expected);
            client.frames.close_channel();
            client.server.await.unwrap();
            assert_eq!(running.load(Ordering::SeqCst), 0);
        }
    }
}

const GOES_AWAY: &str = "The server is shutting down";

/// A server that stops lets the operations go on for some time, and then ends them.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_closes_its_connections() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    for protocol in PROTOCOLS {
        let shutdown = Shutdown::default();
        let options = WebSocketOptions::default()
            .keepalive_interval(None)
            .write_timeout(None)
            .connection_init_timeout(None)
            .shutdown(&shutdown);
        let connect = || Client::connect(connection_with(schema.clone(), protocol, &options));
        let mut idle = connect();
        idle.send(INIT);
        assert_eq!(idle.text().await, ACK);
        let not_initialised = connect();
        let mut stops = connect();
        let mut runs = connect();
        for client in [&mut stops, &mut runs] {
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
            client.send(&subscribe(protocol, 1, "subscription { silent }"));
        }
        // This one takes nothing.
        let mut blocked = connect();
        blocked.send(INIT);
        assert_eq!(blocked.text().await, ACK);
        blocked.gate.shut();
        blocked.send(&subscribe(protocol, 1, "subscription { silent }"));
        blocked.send(&subscribe(protocol, 2, "{ value }"));
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        assert_eq!(running.load(Ordering::SeqCst), 3);

        let late = accepted(protocol, &options);
        let start = Instant::now();
        // Without waiting for it, this starts as well.
        drop(shutdown.close(TIMEOUT));
        idle.is_closed(WsCloseCode::GoingAway, GOES_AWAY).await;
        not_initialised
            .is_closed(WsCloseCode::GoingAway, GOES_AWAY)
            .await;
        // One that was accepted just before is closed as well.
        let late = Client::connect(WebSocketConnection::new(schema.clone(), late));
        late.is_closed(WsCloseCode::GoingAway, GOES_AWAY).await;

        runs.send(&subscribe(protocol, 2, "{ value }"));
        let refused = runs.text().await;
        assert!(refused.contains(r#""type":"error","id":"2""#), "{refused}");
        assert!(
            refused.contains(r#""code":"SERVER_SHUTTING_DOWN""#),
            "{refused}"
        );
        assert!(runs.received.try_recv().is_err());

        // It ends with its last operation.
        let stop = match protocol {
            WebSocketProtocols::GraphqlTransportWs => "complete",
            WebSocketProtocols::GraphqlWs => "stop",
        };
        stops.send(&format!(r#"{{"type":"{stop}","id":"1"}}"#));
        if protocol == WebSocketProtocols::GraphqlWs {
            assert_eq!(stops.text().await, r#"{"type":"complete","id":"1"}"#);
        }
        stops.is_closed(WsCloseCode::GoingAway, GOES_AWAY).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // The others end at the deadline, which the first call has set.
        tokio::join!(
            shutdown.close(Duration::ZERO),
            shutdown.close(Duration::from_secs(60)),
        );
        assert_eq!(start.elapsed(), TIMEOUT);
        assert_eq!(running.load(Ordering::SeqCst), 0);
        runs.is_closed(WsCloseCode::GoingAway, GOES_AWAY).await;
        blocked.server.await.unwrap();
        // There is none left to wait for.
        shutdown.close(TIMEOUT).await;
        assert_eq!(start.elapsed(), TIMEOUT);
    }
}

/// An operation that has an end gets to it.
#[tokio::test(start_paused = true)]
async fn an_operation_ends_before_a_server_that_stops() {
    for protocol in PROTOCOLS {
        let shutdown = Shutdown::default();
        let options = WebSocketOptions::default().shutdown(&shutdown);
        let mut client = Client::connect(connection_with(schema(), protocol, &options));
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        client.gate.shut();
        client.send(&subscribe(protocol, 1, "{ value }"));
        client.send(&subscribe(protocol, 2, "{ value }"));
        // It waits for the client with the first answer now.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let closed = shutdown.close(Duration::from_secs(10));
        client.gate.open();
        closed.await;
        let mut texts = Vec::new();
        while let WsMessage::Text(text) = client.next().await {
            texts.push(text);
        }
        let ended = |id: usize| format!(r#"{{"type":"complete","id":"{id}"}}"#);
        assert!(texts.contains(&ended(1)), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|text| text.contains(r#""data":{"value":1}"#))
        );
    }
}

#[test]
fn a_server_that_stops_accepts_no_connection() {
    let shutdown = Shutdown::default();
    let options = WebSocketOptions::default().shutdown(&shutdown);
    let headers = [("sec-websocket-protocol", "graphql-transport-ws")];
    let head = head("GET", "", headers);
    let accepted = options.accept(&head).unwrap();
    assert_eq!(accepted.protocol(), WebSocketProtocols::GraphqlTransportWs);
    drop(shutdown.close(Duration::ZERO));
    let refusal = options.accept(&head).unwrap_err();
    assert_eq!(refusal, WebSocketRefusal::ShuttingDown);
    assert_eq!(refusal.status().as_u16(), 503);
}

/// A connection counts from when it is accepted, also if its server has the socket later.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_waits_for_a_connection_that_was_accepted() {
    let timeout = Duration::from_secs(10);
    for protocol in PROTOCOLS {
        let shutdown = Shutdown::default();
        let options = WebSocketOptions::default().shutdown(&shutdown);
        let [served, dropped] = [(); 2].map(|()| accepted(protocol, &options));
        let mut closed = shutdown.close(timeout);
        assert!(futures_util::poll!(&mut closed).is_pending());
        drop(dropped);
        assert!(futures_util::poll!(&mut closed).is_pending());
        // It has nothing to do, so it ends as soon as it is served.
        let client = Client::connect(WebSocketConnection::new(schema(), served));
        closed.await;
        let reason = "The server is shutting down";
        client.is_closed(WsCloseCode::GoingAway, reason).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_that_is_gone_without_a_word_is_noticed() {
    let interval = DEFAULT_KEEPALIVE_INTERVAL;
    for protocol in PROTOCOLS {
        let mut client = Client::connect(connection(schema(), protocol));
        let start = Instant::now();
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        loop {
            match client.next().await {
                WsMessage::Ping => assert_eq!(protocol, PROTOCOLS[1]),
                WsMessage::Text(text) if text == r#"{"type":"ping"}"# => {
                    assert_eq!(protocol, PROTOCOLS[0]);
                }
                WsMessage::Text(text) => assert_eq!(text, r#"{"type":"ka"}"#),
                end => {
                    let timeout = WsMessage::Close(WsCloseCode::Timeout, "timeout".into());
                    assert_eq!(end, timeout);
                    break;
                }
            }
        }
        assert!(start.elapsed() > interval, "{:?}", start.elapsed());
        assert!(start.elapsed() <= interval * 2, "{:?}", start.elapsed());
        client.server.await.unwrap();
    }
}

/// Any frame says that the client is there, and without an interval nothing is asked.
#[tokio::test(start_paused = true)]
async fn a_client_that_answers_stays() {
    for protocol in PROTOCOLS {
        let mut client = Client::connect(connection(schema(), protocol));
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        let mut asked = 0;
        while asked < 10 {
            let message = client.next().await;
            assert!(!matches!(message, WsMessage::Close(..)), "{message:?}");
            if message != WsMessage::Text(r#"{"type":"ka"}"#.into()) {
                asked += 1;
                client.frame(WsFrame::Alive);
            }
        }

        let options = WebSocketOptions::default().keepalive_interval(None);
        let connection = connection_with(schema(), protocol, &options);
        let mut client = Client::connect(connection);
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        tokio::time::sleep(DEFAULT_KEEPALIVE_INTERVAL * 100).await;
        assert!(client.received.try_recv().is_err());
        assert!(!client.server.is_finished());
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_has_to_initialise_the_connection() {
    let start = Instant::now();
    let protocol = WebSocketProtocols::GraphqlTransportWs;
    let client = Client::connect(connection(schema(), protocol));
    let reason = "Connection initialisation timeout";
    client.is_closed(WsCloseCode::InitTimeout, reason).await;
    assert_eq!(start.elapsed(), DEFAULT_CONNECTION_INIT_TIMEOUT);

    let options = WebSocketOptions::default()
        .connection_init_timeout(None)
        .keepalive_interval(None);
    let connection = connection_with(schema(), protocol, &options);
    let mut client = Client::connect(connection);
    tokio::time::sleep(DEFAULT_CONNECTION_INIT_TIMEOUT * 100).await;
    client.send(INIT);
    assert_eq!(client.text().await, ACK);
}

const EXPIRED: &str = "The connection has expired";
const ENDED: &str = "The server has closed the connection";

/// The options of a server whose connections end by this.
fn ends_by(handle: &WebSocketHandle) -> WebSocketOptions {
    let handle = handle.clone();
    WebSocketOptions::default().on_connection_init(move |_| {
        let mut data = Data::default();
        data.insert(handle.clone());
        async move { Ok(data) }
    })
}

#[tokio::test(start_paused = true)]
async fn a_connection_ends_when_its_time_is_over() {
    const TIME: Duration = Duration::from_secs(25);
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    for protocol in PROTOCOLS {
        let handle = WebSocketHandle::default();
        handle.close_after(TIME);
        let options = ends_by(&handle).keepalive_interval(None);
        let start = Instant::now();
        let mut client = Client::connect(connection_with(schema.clone(), protocol, &options));
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        client.send(&subscribe(protocol, 1, "subscription { silent }"));
        // An event that comes before is there, and the one after it is not.
        client.send(&subscribe(protocol, 2, "subscription { slow }"));
        let event = client.text().await;
        assert!(event.contains(r#"{"slow":0}"#), "{event}");
        assert_eq!(start.elapsed(), Duration::from_secs(20));
        assert_eq!(running.load(Ordering::SeqCst), 2);
        client.is_closed(WsCloseCode::Forbidden, EXPIRED).await;
        assert_eq!(start.elapsed(), TIME);
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn the_time_of_a_connection_can_be_set_again() {
    const HOUR: Duration = Duration::from_secs(3_600);
    let [newer, older] = PROTOCOLS;
    let handle = WebSocketHandle::default();
    handle.close_after(HOUR);
    let options = ends_by(&handle).keepalive_interval(None);
    let options = &options;
    let connect = |protocol| async move {
        let mut client = Client::connect(connection_with(schema(), protocol, options));
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        client
    };
    let start = Instant::now();
    let first = connect(newer).await;
    tokio::time::sleep(HOUR / 2).await;
    // It is longer for the one that is open.
    handle.close_after(HOUR);
    tokio::task::yield_now().await;
    tokio::time::sleep(HOUR / 4).await;
    // The time of this one starts now.
    let second = connect(older).await;
    first.is_closed(WsCloseCode::Forbidden, EXPIRED).await;
    assert_eq!(start.elapsed(), HOUR * 3 / 2);
    // It has no end, and then one that is shorter.
    handle.close_after(None);
    tokio::task::yield_now().await;
    tokio::time::sleep(HOUR * 24).await;
    second.send(r#"{"type":"ping"}"#);
    let start = Instant::now();
    handle.close_after(Duration::from_secs(1));
    let mut second = second;
    assert_eq!(second.text().await, r#"{"type":"pong"}"#);
    second.is_closed(WsCloseCode::Forbidden, EXPIRED).await;
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn a_connection_can_be_ended_from_outside() {
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(running.clone())).unwrap();
    for protocol in PROTOCOLS {
        let handle = WebSocketHandle::default();
        let options = ends_by(&handle)
            .keepalive_interval(None)
            .write_timeout(None);
        let connect = || Client::connect(connection_with(schema.clone(), protocol, &options));
        let (mut idle, mut runs, mut blocked) = (connect(), connect(), connect());
        for client in [&mut idle, &mut runs, &mut blocked] {
            client.send(INIT);
            assert_eq!(client.text().await, ACK);
        }
        runs.send(&subscribe(protocol, 1, "subscription { silent }"));
        // This one takes nothing, and nothing else would end it.
        blocked.send(&subscribe(protocol, 1, "subscription { silent }"));
        while running.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        blocked.gate.shut();
        blocked.send(&subscribe(protocol, 2, "{ value }"));
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        assert_eq!(running.load(Ordering::SeqCst), 2);

        let start = Instant::now();
        handle.close();
        idle.is_closed(WsCloseCode::Forbidden, ENDED).await;
        runs.is_closed(WsCloseCode::Forbidden, ENDED).await;
        blocked.server.await.unwrap();
        assert_eq!(running.load(Ordering::SeqCst), 0);
        // It cannot be taken back, and one that comes later ends as well.
        handle.close_after(None);
        let mut late = connect();
        late.send(INIT);
        late.send(&subscribe(protocol, 1, "subscription { silent }"));
        assert_eq!(late.text().await, ACK);
        late.is_closed(WsCloseCode::Forbidden, ENDED).await;
        assert_eq!(running.load(Ordering::SeqCst), 0);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}

/// The data of `on_connection_init` counts before that of the HTTP request.
#[tokio::test(start_paused = true)]
async fn the_http_request_can_have_the_time_of_a_connection() {
    let protocol = WebSocketProtocols::GraphqlTransportWs;
    let (of_request, of_init) = (WebSocketHandle::default(), WebSocketHandle::default());
    for (options, handle) in [
        (WebSocketOptions::default(), &of_request),
        (ends_by(&of_init), &of_init),
    ] {
        let mut data = Data::default();
        data.insert(of_request.clone());
        let connection = connection_with(schema(), protocol, &options).connection_data(data);
        let mut client = Client::connect(connection);
        client.send(INIT);
        assert_eq!(client.text().await, ACK);
        handle.close();
        client.is_closed(WsCloseCode::Forbidden, ENDED).await;
    }
}

/// The options have the callbacks for all connections, and each connection its own data.
#[tokio::test(start_paused = true)]
async fn a_connection_has_data_and_callbacks() {
    async fn session(payload: Value) -> graphql_turbo::Result<Data> {
        let mut data = Data::default();
        if let Value::String(session) = payload {
            data.insert(Session(session.to_string()));
        }
        Ok(data)
    }
    let options = WebSocketOptions::default()
        .on_connection_init(session)
        .on_ping(|data, payload| {
            assert!(data.is_some());
            async move { Ok(payload) }
        });
    let connect = |user| {
        let mut data = Data::default();
        data.insert(User(user));
        data.insert(Session("before".to_owned()));
        connection_with(schema(), WebSocketProtocols::GraphqlTransportWs, &options)
            .connection_data(data)
    };
    for (connection, payload, who) in [
        (connect("a"), r#","payload":"b""#, "a b"),
        (connect("b"), "", "b before"),
    ] {
        let mut client = Client::connect(connection);
        client.send(&format!(r#"{{"type":"connection_init"{payload}}}"#));
        assert_eq!(client.text().await, ACK);
        client.send(r#"{"type":"ping","payload":1}"#);
        assert_eq!(client.text().await, r#"{"type":"pong","payload":1}"#);
        client.send(&subscribe(
            WebSocketProtocols::GraphqlTransportWs,
            1,
            "{ who }",
        ));
        let expected =
            format!(r#"{{"type":"next","id":"1","payload":{{"data":{{"who":"{who}"}}}}}}"#);
        assert_eq!(client.text().await, expected);
    }
}

fn head<'a, const N: usize>(
    method: &'a str,
    query: &'a str,
    headers: [(&'a str, &'a str); N],
) -> RequestHead<'a, [(&'a str, &'a str); N]> {
    RequestHead::new(method, query, headers)
}

/// A client that knows both protocols gets the newer one, in whatever order it names them.
#[test]
fn the_newer_protocol_is_preferred() {
    let name = "Sec-WebSocket-Protocol";
    let options = WebSocketOptions::default();
    let new = Some(WebSocketProtocols::GraphqlTransportWs);
    let old = Some(WebSocketProtocols::GraphqlWs);
    for (first, second, protocol) in [
        ("graphql-transport-ws", "", new),
        ("graphql-ws", "", old),
        ("graphql-ws, graphql-transport-ws", "", new),
        ("graphql-transport-ws,graphql-ws", "", new),
        ("graphql-ws", "graphql-transport-ws", new),
        ("other, graphql-ws", "another", old),
        ("other", "", None),
        ("", "", None),
    ] {
        let head = head("GET", "", [(name, first), (name, second)]);
        let accepted = options.accept(&head);
        let accepted = accepted.map(|accepted| accepted.protocol());
        assert_eq!(accepted.ok(), protocol, "{first:?} {second:?}");
        if let Err(refusal) = accepted {
            assert_eq!(refusal.status(), 400);
        }
    }
}

#[test]
fn a_page_has_to_be_one_of_the_policy() {
    let listed = OriginPolicy::listed(["https://app.example"]).unwrap();
    let options = |policy| WebSocketOptions::default().origin_policy(policy);
    for (options, origin, status) in [
        (WebSocketOptions::default(), "https://api.example", None),
        (
            WebSocketOptions::default(),
            "https://app.example",
            Some(403),
        ),
        (options(listed.clone()), "https://app.example", None),
        (options(listed), "https://api.example", Some(403)),
        (options(OriginPolicy::any()), "null", None),
    ] {
        let headers = [
            ("host", "api.example"),
            ("origin", origin),
            ("sec-websocket-protocol", "graphql-ws"),
        ];
        let refusal = options.accept(&head("GET", "", headers)).err();
        let refused = refusal.map(|refusal| refusal.to_http().status().as_u16());
        assert_eq!(refused, status, "{origin}");
    }
}

/// The answer to a request with the body in two pieces.
async fn ask<const N: usize>(
    head: &RequestHead<'_, [(&str, &str); N]>,
    body: &str,
) -> HttpResponse<ResponseBody> {
    let (first, last) = body.split_at(body.len() / 2);
    let pieces = [first, last].map(|piece| Ok(piece.to_owned().into()));
    let body = || stream::iter(pieces).boxed();
    let schema = Schema::new(Query, EmptyMutation, Silent(Arc::default())).unwrap();
    let request = IncomingRequest::new(head, RequestOptions::default(), &Runtime::tokio(), body);
    let response = match request {
        Ok(request) => {
            let set_data = |data: &mut Data| data.insert(User("a"));
            request.respond(schema, set_data).await
        }
        Err(refusal) => Err(refusal),
    };
    response.unwrap_or_else(|refusal| refusal.to_http())
}

async fn text(response: HttpResponse<ResponseBody>) -> String {
    let body = match response.into_body() {
        ResponseBody::Full(body) => body,
        ResponseBody::Stream(parts) => {
            let parts: Vec<_> = parts.collect().await;
            parts.concat()
        }
    };
    String::from_utf8(body).unwrap()
}

const PREFLIGHT: (&str, &str) = ("x-graphql-turbo-preflight", "1");

#[cfg(feature = "multipart")]
#[tokio::test(start_paused = true)]
async fn a_form_has_its_response() {
    let body = "--x\r\ncontent-disposition: form-data; name=\"operations\"\r\n\r\n\
        {\"query\":\"{ who }\"}\r\n\
        --x\r\ncontent-disposition: form-data; name=\"map\"\r\n\r\n{}\r\n--x--\r\n";
    let form = ("content-type", "multipart/form-data; boundary=x");
    let response = ask(&head("POST", "", [form, PREFLIGHT]), body).await;
    assert_eq!(response.status(), 200);
    assert_eq!(text(response).await, r#"{"data":{"who":"a -"}}"#);
}

#[tokio::test(start_paused = true)]
async fn requests_have_their_response() {
    const JSON: (&str, &str) = ("content-type", "application/json");
    const MIXED: (&str, &str) = (
        "accept",
        r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
    );
    let who = r#"{"query":"{ who }"}"#;
    let list = format!("[{who},{who}]");
    let answer = r#"{"data":{"who":"a -"}}"#;
    let both = format!("[{answer},{answer}]");
    let none = ("x-other", "");
    for (head, body, status, expected) in [
        (
            head("GET", "query=%7Bwho%7D", [PREFLIGHT, none]),
            "",
            200,
            answer,
        ),
        (head("POST", "", [JSON, none]), who, 200, answer),
        (head("POST", "", [JSON, none]), &list, 200, &both),
    ] {
        let response = ask(&head, body).await;
        assert_eq!(response.status(), status, "{head:?}");
        assert_eq!(text(response).await, expected, "{head:?}");
    }
    for (head, body, status) in [
        (head("PUT", "", [JSON, none]), who, 405),
        (head("POST", "", [none, none]), who, 415),
        (head("POST", "", [JSON, none]), "{", 400),
        (head("POST", "", [JSON, MIXED]), &list, 422),
    ] {
        let response = ask(&head, body).await;
        assert_eq!(response.status(), status, "{head:?}");
        assert!(text(response).await.contains(r#""errors":[{"#), "{head:?}");
    }

    let numbers = r#"{"query":"subscription { numbers }"}"#;
    let response = ask(&head("POST", "", [JSON, MIXED]), numbers).await;
    let headers = response.headers();
    assert_eq!(headers["content-type"], "multipart/mixed; boundary=graphql");
    assert_eq!(headers["cache-control"], "no-store");
    let parts = text(response).await;
    for number in 0..2 {
        let expected = format!(r#"{{"data":{{"numbers":{number}}}}}"#);
        assert!(parts.contains(&expected), "{parts}");
    }
}

/// A subscription whose events come as the parts of a body.
struct InParts {
    pieces: BoxStream<'static, Bytes>,
    running: Arc<AtomicUsize>,
}

/// The response to a subscription that the client takes in parts.
async fn subscribe_in_parts(
    field: &str,
    options: RequestOptions,
    running: Arc<AtomicUsize>,
) -> HttpResponse<ResponseBody> {
    let head = head(
        "POST",
        "",
        [
            ("content-type", "application/json"),
            (
                "accept",
                "multipart/mixed;boundary=graphql;subscriptionSpec=1.0",
            ),
        ],
    );
    let body = format!(r#"{{"query":"subscription {{ {field} }}"}}"#);
    let body = || stream::iter([Ok(body.into())]).boxed();
    let request = IncomingRequest::new(&head, options, &Runtime::tokio(), body)
        .ok()
        .unwrap();
    let exchange = request
        .exchange()
        .await
        .unwrap_or_else(|refusal| panic!("{:?}", refusal.error));
    let schema = Schema::new(Query, EmptyMutation, Silent(running)).unwrap();
    exchange.execute(schema).await
}

impl InParts {
    async fn new(field: &str, options: MultipartResponseOptions) -> Self {
        Self::with(field, RequestOptions::default().multipart_response(options)).await
    }

    async fn with(field: &str, options: RequestOptions) -> Self {
        let running = Arc::new(AtomicUsize::new(0));
        let response = subscribe_in_parts(field, options, running.clone()).await;
        let ResponseBody::Stream(pieces) = response.into_body() else {
            panic!("the body is no stream");
        };
        Self { pieces, running }
    }

    fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Takes the pieces up to the one that ends with this.
    async fn read_to(&mut self, end: &str) -> String {
        let mut read = Vec::new();
        while !read.ends_with(end.as_bytes()) {
            assert!(read.len() < 100 * 1024, "{end:?} does not come");
            let piece = tokio::time::timeout(DEFAULT_KEEPALIVE_INTERVAL * 2, self.pieces.next());
            read.extend(piece.await.expect("nothing comes").expect("the body ended"));
        }
        String::from_utf8(read).unwrap()
    }
}

const PART: &str = "\r\nContent-Type: application/json\r\n\r\n";
const A_MOMENT: Duration = Duration::from_millis(1);

#[tokio::test(start_paused = true)]
async fn a_body_in_parts_ends_when_the_client_takes_nothing() {
    let timeout = Duration::from_secs(5);
    let options = MultipartResponseOptions::default();
    for (options, timeout) in [
        (options, DEFAULT_WRITE_TIMEOUT),
        (options.write_timeout(timeout), timeout),
        // The time is the same if there is nothing else to send.
        (
            options.write_timeout(timeout).keepalive_interval(None),
            timeout,
        ),
    ] {
        let mut body = InParts::new("long", options).await;
        body.read_to(LONG).await;
        assert_eq!(body.running(), 1);
        tokio::time::sleep(timeout - A_MOMENT).await;
        assert_eq!(body.running(), 1);
        tokio::time::sleep(timeout + A_MOMENT * 2).await;
        assert_eq!(body.running(), 0);
        // There is no last boundary.
        assert_eq!(body.pieces.next().await, None);
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_can_have_all_the_time_to_take_a_part() {
    let options = MultipartResponseOptions::default().write_timeout(None);
    let mut body = InParts::new("long", options).await;
    body.read_to(PART).await;
    tokio::time::sleep(DEFAULT_WRITE_TIMEOUT * 10).await;
    assert_eq!(body.running(), 1);
    body.read_to("\r\n--graphql").await;
}

#[tokio::test(start_paused = true)]
async fn a_client_that_takes_a_part_slowly_stays() {
    let options = MultipartResponseOptions::default().keepalive_interval(None);
    let mut body = InParts::new("long", options).await;
    let mut read = body.read_to(PART).await;
    let mut pieces = 0;
    while !read.ends_with("\r\n--graphql") {
        tokio::time::sleep(DEFAULT_WRITE_TIMEOUT - A_MOMENT).await;
        let piece = body.pieces.next().await.expect("the body ended");
        read.push_str(std::str::from_utf8(&piece).unwrap());
        pieces += 1;
    }
    assert!(pieces > 3, "{pieces}");
    let event = LONG.repeat(40 * 1024);
    let part = format!(r#"{{"payload":{{"data":{{"long":"{event}"}}}}}}"#);
    assert_eq!(read, format!("--graphql{PART}{part}\r\n--graphql"));
    assert_eq!(body.running(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_client_gets_a_part_when_there_is_nothing_else() {
    let mut body = InParts::new("slow", MultipartResponseOptions::default()).await;
    let start = Instant::now();
    assert_eq!(body.read_to("--graphql").await, "--graphql");
    for (seconds, part) in [
        (20, r#"{"payload":{"data":{"slow":0}}}"#),
        (40, r#"{"payload":{"data":{"slow":1}}}"#),
        (70, "{}"),
        (100, "{}"),
        (130, "{}"),
    ] {
        let read = body.read_to("\r\n--graphql").await;
        assert_eq!(read, format!("{PART}{part}\r\n--graphql"));
        assert_eq!(start.elapsed().as_secs(), seconds, "{part}");
    }
    assert_eq!(body.running(), 1);
}

/// A server that waits for the next piece has sent the one before.
#[tokio::test(start_paused = true)]
async fn a_body_in_parts_can_wait_for_its_events() {
    let options = MultipartResponseOptions::default().keepalive_interval(None);
    let mut body = InParts::new("slow", options).await;
    for _ in 0..2 {
        body.read_to("\r\n--graphql").await;
    }
    let waited = tokio::time::timeout(DEFAULT_WRITE_TIMEOUT * 10, body.pieces.next()).await;
    assert!(waited.is_err());
    assert_eq!(body.running(), 1);
    let running = body.running.clone();
    drop(body);
    assert_eq!(running.load(Ordering::SeqCst), 0);
}

/// What a client gets for a subscription that ends with the server, after its events.
fn last_part() -> String {
    let error =
        format!(r#"{{"message":"{GOES_AWAY}","extensions":{{"code":"SERVER_SHUTTING_DOWN"}}}}"#);
    format!("{PART}{{\"payload\":null,\"errors\":[{error}]}}\r\n--graphql--\r\n")
}

/// The server would wait for the end of these, as they are requests over HTTP.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_ends_its_bodies_in_parts() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let without_timers = MultipartResponseOptions::default()
        .keepalive_interval(None)
        .write_timeout(None);
    for options in [MultipartResponseOptions::default(), without_timers] {
        let shutdown = Shutdown::default();
        let options = RequestOptions::default()
            .multipart_response(options)
            .shutdown(&shutdown);
        // The server waits for more of these two, and one of them has sent nothing yet.
        let mut waits = InParts::with("silent", options.clone()).await;
        let mut runs = InParts::with("long", options.clone()).await;
        assert_eq!(waits.pieces.next().now_or_never(), None);
        runs.read_to("\r\n--graphql").await;
        assert_eq!(runs.pieces.next().now_or_never(), None);
        // The client of this one takes nothing. The server has not looked at the last yet.
        let mut blocked = InParts::with("long", options.clone()).await;
        blocked.read_to(LONG).await;
        let untouched = InParts::with("silent", options.clone()).await;
        let mut ends = InParts::with("numbers", options.clone()).await;

        let start = Instant::now();
        let closed = shutdown.close(TIMEOUT);
        let running = Arc::new(AtomicUsize::new(0));
        let refused = subscribe_in_parts("silent", options, running.clone()).await;
        assert_eq!(refused.status(), 503);
        let refused = text(refused).await;
        assert!(
            refused.contains(r#""code":"SERVER_SHUTTING_DOWN""#),
            "{refused}"
        );
        assert_eq!(running.load(Ordering::SeqCst), 0);
        // This one gets to its end.
        let end = ends.read_to("--graphql--\r\n").await;
        assert!(end.contains(r#"{"numbers":1}"#), "{end}");
        drop(ends);

        let all = [&waits, &runs, &blocked, &untouched].map(|body| body.running.clone());
        let read = async {
            for body in [&mut waits, &mut runs] {
                let mut read = body.pieces.next().await.expect("the body ended").to_vec();
                assert_eq!(start.elapsed(), TIMEOUT);
                read.extend(body.read_to("--\r\n").await.bytes());
                let read = String::from_utf8(read).unwrap();
                assert!(read.ends_with(&last_part()), "{read}");
                assert_eq!(body.pieces.next().await, None);
            }
        };
        tokio::join!(read, closed);
        assert_eq!(start.elapsed(), TIMEOUT);
        assert!(
            all.iter()
                .all(|running| running.load(Ordering::SeqCst) == 0)
        );

        // The event that was begun comes whole if the client goes on.
        let read = blocked.read_to("--\r\n").await;
        let end = format!("\"}}}}}}\r\n--graphql{}", last_part());
        assert!(read.ends_with(&end));
        // The client had one piece of it.
        let begin = r#"{"payload":{"data":{"long":""#.len();
        assert_eq!(read.len(), begin + 40 * 1024 - 16 * 1024 + end.len());
    }
}

/// The head of a request says enough to refuse it, and one with `GET` has no body.
#[tokio::test]
async fn a_body_is_only_read_if_it_is_needed() {
    let json = [("content-type", "application/json")];
    let body = || panic!("the body is read");
    let options = RequestOptions::default();
    let get = head("GET", "query=%7Bvalue%7D", json);
    let request = IncomingRequest::new(&get, options.clone(), &Runtime::tokio(), body).ok();
    assert_eq!(request.unwrap().single().await.unwrap().query, "{value}");
    let put = head("PUT", "", json).refused_body(RefusedBody::Drop);
    let request = IncomingRequest::new(&put, options.clone(), &Runtime::tokio(), body);
    assert!(request.is_err());

    let broken = || stream::iter([Err(ParseRequestError::InvalidBodyEncoding)]).boxed();
    let request =
        IncomingRequest::new(&head("POST", "", json), options, &Runtime::tokio(), broken).ok();
    let refusal = request.unwrap().batch().await.unwrap_err();
    assert!(matches!(
        refusal.error,
        ParseRequestError::InvalidBodyEncoding
    ));
}

/// A body that says when it is dropped, and how many pieces were taken of it.
fn watched(
    pieces: impl Stream<Item = &'static [u8]> + Send + 'static,
) -> (RequestBody, Arc<AtomicUsize>, oneshot::Receiver<()>) {
    let (dropped, is_dropped) = oneshot::channel::<()>();
    let taken = Arc::new(AtomicUsize::new(0));
    let count = taken.clone();
    let body = pieces.map(move |piece| {
        let _ = &dropped;
        count.fetch_add(1, Ordering::SeqCst);
        Ok(Bytes::from_static(piece))
    });
    (body.boxed(), taken, is_dropped)
}

/// Refused for its type, and for its length.
const REFUSED: [(&str, &[u8], u16); 2] = [
    ("text/plain", b"x", 415),
    ("application/json", &[b' '; 1_001], 413),
];

/// The status that a request with this body is refused with.
async fn refuse(content_type: &str, body: RequestBody) -> u16 {
    let headers = [("content-type", content_type)];
    let options = RequestOptions::default().max_json_size(1_000);
    let request = IncomingRequest::new(
        &head("POST", "", headers),
        options,
        &Runtime::tokio(),
        || body,
    );
    let refusal = match request {
        Ok(request) => request.batch().await.err(),
        Err(refusal) => Some(refusal),
    };
    refusal.unwrap().to_http().status().as_u16()
}

/// Neither a client that is silent nor one that sends a byte now and then is waited for any
/// longer than the others, and the answer waits for none of them.
#[tokio::test(start_paused = true)]
async fn the_rest_of_a_refused_body_is_read_for_10_seconds() {
    let slow = || {
        stream::repeat(&b"x"[..]).then(|byte| async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            byte
        })
    };
    for (content_type, first, status) in REFUSED {
        for (more, pieces) in [(stream::pending().boxed(), 1), (slow().boxed(), 4)] {
            let (body, taken, dropped) = watched(stream::iter([first]).chain(more));
            let start = Instant::now();
            assert_eq!(refuse(content_type, body).await, status);
            assert_eq!(start.elapsed(), Duration::ZERO);
            assert!(dropped.await.is_err());
            assert_eq!(start.elapsed().as_secs(), 10, "{status}");
            assert_eq!(taken.load(Ordering::SeqCst), pieces, "{status}");
        }
    }
}

/// As much as a body may have that is not refused.
#[tokio::test(start_paused = true)]
async fn the_rest_of_a_refused_body_has_a_limit() {
    for (content_type, first, status) in REFUSED {
        let rest = stream::repeat(&b"0123456789"[..]);
        let (body, taken, dropped) = watched(stream::iter([first]).chain(rest));
        let start = Instant::now();
        assert_eq!(refuse(content_type, body).await, status);
        assert!(dropped.await.is_err());
        assert_eq!(start.elapsed(), Duration::ZERO);
        // 1,000 bytes, and the piece that is too much. What was read before the request was
        // refused does not count.
        let most = 1 + 1_000 / 10 + 1;
        let taken = taken.load(Ordering::SeqCst);
        assert!((most - 1..=most).contains(&taken), "{status}: {taken}");
    }
}

/// Without tasks.
struct NoTasks;

impl Spawn for NoTasks {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        panic!("there is nothing left")
    }
}

/// With HTTP/2 the answer comes whole also if the body is dropped.
#[tokio::test]
async fn only_http_1_needs_the_rest_of_a_refused_body() {
    for (content_type, first, status) in REFUSED {
        for version in [Version::HTTP_2, Version::HTTP_3] {
            let (body, taken, dropped) = watched(stream::iter([first]).chain(stream::pending()));
            let headers = [("content-type", content_type)];
            let head = head("POST", "", headers).version(version);
            let options = RequestOptions::default().max_json_size(1_000);
            let runtime = Runtime::new(NoTasks, TokioTimer::default());
            let request = IncomingRequest::new(&head, options, &runtime, || body);
            let refusal = async { request?.batch().await }.await.unwrap_err();
            assert_eq!(refusal.to_http().status(), status);
            assert!(dropped.await.is_err());
            assert!(taken.load(Ordering::SeqCst) <= 1, "{status}");
        }
    }
}

/// There is nothing to do for a request that is not refused, nor for one that is refused
/// when all of its body is there.
#[tokio::test]
async fn only_the_rest_of_a_refused_body_is_read() {
    let json = [("content-type", "application/json")];
    let never = Runtime::new(NoTasks, TokioTimer::default());
    for (method, body, is_refused) in [
        ("POST", r#"{"query":"{ value }"}"#, false),
        ("POST", r#"{"query":"{ value }""#, true),
        ("PUT", "", true),
    ] {
        let pieces = || stream::iter([Ok(body.into())]).boxed();
        let options = RequestOptions::default();
        let request = IncomingRequest::new(&head(method, "", json), options, &never, pieces);
        let request = async { request?.batch().await }.await;
        assert_eq!(request.is_err(), is_refused, "{method} {body}");
    }
    let get = head("GET", "query=%7Bvalue%7D", json);
    let body = || panic!("the body is read");
    let request = IncomingRequest::new(&get, RequestOptions::default(), &never, body);
    assert!(request.is_ok());
}

/// Is busy every other time it is asked, and fails after `limit` messages.
struct SlowSink {
    sent: Arc<Mutex<Vec<String>>>,
    limit: usize,
    is_busy: bool,
    is_flushed: bool,
}

impl SlowSink {
    fn poll(&mut self) -> Poll<Result<(), ()>> {
        self.is_busy = !self.is_busy;
        if self.is_busy {
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }
}

impl Sink<WsMessage> for SlowSink {
    type Error = ();

    fn poll_ready(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
        assert!(self.is_flushed);
        if self.sent.lock().unwrap().len() == self.limit {
            return Poll::Ready(Err(()));
        }
        self.poll()
    }

    fn start_send(mut self: Pin<&mut Self>, message: WsMessage) -> Result<(), ()> {
        self.is_flushed = false;
        let text = message.into_text().unwrap();
        self.sent.lock().unwrap().push(text);
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
        ready!(self.poll())?;
        self.is_flushed = true;
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
        Poll::Ready(Ok(()))
    }
}

/// What a client gets for a query over a stream and a sink, and whether the connection
/// ended then.
fn answers(limit: usize) -> (Vec<String>, bool) {
    let subscribe = r#"{"type":"subscribe","id":"1","payload":{"query":"{ value }"}}"#;
    let frames = [
        WsFrame::Alive,
        WsFrame::Message(r#"{"type":"connection_init"}"#.into()),
        WsFrame::Message(subscribe.into()),
    ];
    let sink = SlowSink {
        sent: Arc::default(),
        limit,
        is_busy: false,
        is_flushed: true,
    };
    let sent = sink.sent.clone();
    let transport = MessageTransport::new(
        stream::iter(frames).chain(stream::pending()),
        sink,
        |mut sink, message| async move {
            sink.send(message).await.map_err(|()| WsClosed)?;
            Ok(sink)
        },
    );
    let connection = connection(schema(), WebSocketProtocols::GraphqlTransportWs);
    let mut serve = pin!(connection.serve(transport, &Runtime::tokio()));
    let mut cx = Context::from_waker(Waker::noop());
    let ended = (0..100).any(|_| serve.as_mut().poll(&mut cx).is_ready());
    let sent = sent.lock().unwrap().clone();
    (sent, ended)
}

#[tokio::test]
async fn test_waits_for_a_slow_client() {
    let expected = [
        r#"{"type":"connection_ack"}"#,
        r#"{"type":"next","id":"1","payload":{"data":{"value":1}}}"#,
        r#"{"type":"complete","id":"1"}"#,
    ];
    assert_eq!(
        answers(usize::MAX),
        (expected.map(String::from).to_vec(), false)
    );
}

#[tokio::test]
async fn test_ends_when_the_client_is_gone() {
    let (sent, ended) = answers(1);
    assert_eq!(sent, [r#"{"type":"connection_ack"}"#]);
    assert!(ended);
}

/// The answer to a ping goes out as a message does, and a client that does not take it is
/// let go.
#[tokio::test(start_paused = true)]
async fn a_stream_and_a_sink_have_the_write_timeout() {
    let timeout = Duration::from_secs(5);
    let options = WebSocketOptions::default()
        .keepalive_interval(None)
        .write_timeout(timeout);
    let protocol = WebSocketProtocols::GraphqlTransportWs;
    let frames = stream::iter([WsFrame::Ping("1".into()), WsFrame::Ping("2".into())]);
    let (sent, mut received) = mpsc::unbounded();
    let transport = MessageTransport::new(
        frames.chain(stream::pending()),
        sent,
        |sent, message| async move {
            sent.unbounded_send(message).map_err(|_| WsClosed)?;
            std::future::pending::<()>().await;
            Ok(sent)
        },
    );
    let start = Instant::now();
    connection_with(schema(), protocol, &options)
        .serve(transport, &Runtime::tokio())
        .await;
    assert!((timeout..=timeout * 2).contains(&start.elapsed()));
    assert_eq!(received.next().await, Some(WsMessage::Pong("1".into())));
    assert_eq!(received.next().await, None);
}
