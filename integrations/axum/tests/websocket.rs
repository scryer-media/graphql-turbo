// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a client sends over a WebSocket, and what a connection takes.

#![cfg(feature = "ws")]

use std::time::Duration;

use axum::{
    Extension, Router,
    extract::{FromRequestParts, WebSocketUpgrade},
    http::Request,
    response::IntoResponse,
    routing::get,
    serve::Listener,
};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Schema, Subscription,
    http::{
        DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, RequestOptions, Shutdown,
        WebSocketOptions,
    },
};
use graphql_turbo_axum::{GraphQLOptions, GraphQLProtocol, GraphQLSubscription, GraphQLWebSocket};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    sync::mpsc,
    time::Instant,
};

#[path = "../../../tests/support/counting.rs"]
#[allow(dead_code)]
mod counting;

struct Query;

#[Object]
impl Query {
    async fn length(&self, of: String) -> usize {
        of.len()
    }
}

fn service() -> GraphQLSubscription {
    GraphQLSubscription::new(Schema::new(Query, EmptyMutation, EmptySubscription).unwrap())
}

/// Connections in memory, so that the memory of a connection is all that is counted.
struct InMemory(mpsc::UnboundedReceiver<DuplexStream>);

impl Listener for InMemory {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (DuplexStream, ()) {
        match self.0.recv().await {
            Some(stream) => (stream, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serves the service to each stream that is sent.
fn serve(
    service: GraphQLSubscription,
    max_json_size: usize,
) -> mpsc::UnboundedSender<DuplexStream> {
    let options = RequestOptions::default().max_json_size(max_json_size);
    let app = Router::new()
        .route_service("/ws", service)
        .layer(GraphQLOptions(options));
    let (streams, received) = mpsc::unbounded_channel();
    tokio::spawn(async move { axum::serve(InMemory(received), app).await.unwrap() });
    streams
}

async fn send(client: &mut DuplexStream, message: &str) {
    send_frame(client, 0x81, message.as_bytes()).await;
}

async fn send_frame(client: &mut DuplexStream, kind: u8, payload: &[u8]) {
    let length = (payload.len() as u64).to_be_bytes();
    // The mask is of zeros, which changes nothing.
    let head = [&[kind, 0x80 | 127], &length[..], &[0; 4]].concat();
    client.write_all(&head).await.unwrap();
    client.write_all(payload).await.unwrap();
}

/// The next message, which is a short one.
async fn receive(client: &mut DuplexStream) -> String {
    assert_eq!(client.read_u8().await.unwrap(), 0x81);
    let length = client.read_u8().await.unwrap();
    assert!(length < 126);
    let mut text = vec![0; usize::from(length)];
    client.read_exact(&mut text).await.unwrap();
    String::from_utf8(text).unwrap()
}

const REQUEST: &str = "GET /ws HTTP/1.1\r\nhost: localhost\r\nconnection: upgrade\r\n\
        upgrade: websocket\r\nsec-websocket-version: 13\r\n\
        sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
        sec-websocket-protocol: graphql-transport-ws\r\n\r\n";

/// Opens a connection, which the server has accepted then.
async fn connect(server: &mpsc::UnboundedSender<DuplexStream>) -> DuplexStream {
    connect_over(server, 64 * 1024).await
}

/// Like [`connect`], with this many bytes between the two sides.
async fn connect_over(server: &mpsc::UnboundedSender<DuplexStream>, room: usize) -> DuplexStream {
    let (mut client, stream) = duplex(room);
    server.send(stream).unwrap();
    client.write_all(REQUEST.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        answer.push(client.read_u8().await.unwrap());
    }
    assert!(answer.starts_with(b"HTTP/1.1 101"));
    send(&mut client, r#"{"type":"connection_init"}"#).await;
    assert_eq!(receive(&mut client).await, r#"{"type":"connection_ack"}"#);
    client
}

/// A site has many connections on which nothing happens most of the time.
#[tokio::test]
async fn an_idle_connection_takes_little_memory() {
    const CONNECTIONS: usize = 100;
    let server = serve(service(), 16 * 1024 * 1024);
    // What is made once is there after the first one.
    let _first = connect(&server).await;
    let mut clients = Vec::with_capacity(CONNECTIONS);
    let start = counting::Start::now();
    for _ in 0..CONNECTIONS {
        clients.push(connect(&server).await);
    }
    let each = start.cost().kept / CONNECTIONS as i64;
    assert!(each < 8 * 1024, "{each} bytes for each connection");
}

/// How much is read at once does not bound how long a message is.
#[tokio::test]
async fn a_message_longer_than_the_buffer_arrives_whole() {
    const MAX: usize = 1024 * 1024;
    let message = |length: usize| {
        let text = "a".repeat(length);
        let query = r#"query($of: String!) { length(of: $of) }"#;
        format!(
            r#"{{"type":"subscribe","id":"1","payload":{{"query":"{query}","variables":{{"of":"{text}"}}}}}}"#
        )
    };
    let length = MAX - message(0).len();
    for service in [
        service(),
        service().options(WebSocketOptions::default().read_buffer_size(0)),
        service().options(WebSocketOptions::default().read_buffer_size(64 * 1024)),
    ] {
        let server = serve(service, MAX);
        let mut client = connect(&server).await;
        send(&mut client, &message(length)).await;
        let expected =
            format!(r#"{{"type":"next","id":"1","payload":{{"data":{{"length":{length}}}}}}}"#);
        assert_eq!(receive(&mut client).await, expected);
        assert_eq!(
            receive(&mut client).await,
            r#"{"type":"complete","id":"1"}"#
        );
    }
}

/// The server says why it closes the connection, and nothing of what it was sent.
#[tokio::test]
async fn a_frame_and_a_message_have_a_limit() {
    const FRAME: usize = 1024;
    const MESSAGE: usize = 4 * 1024;
    /// The first byte of a frame of text: alone, the first of several, and those after it.
    const WHOLE: u8 = 0x81;
    const FIRST: u8 = 0x01;
    const NEXT: u8 = 0x00;
    const LAST: u8 = 0x80;
    let service = service().options(WebSocketOptions::default().max_frame_size(FRAME));
    let server = serve(service, MESSAGE);
    let ping = |length: usize| format!("{:<length$}", r#"{"type":"ping"}"#);
    let whole = |length: usize| vec![(WHOLE, ping(length))];
    let in_parts = |length: usize| {
        let mut message = ping(length);
        let mut frames = Vec::new();
        while message.len() > FRAME {
            let rest = message.split_off(FRAME);
            let kind = if frames.is_empty() { FIRST } else { NEXT };
            frames.push((kind, std::mem::replace(&mut message, rest)));
        }
        frames.push((LAST, message));
        frames
    };
    for (frames, is_taken) in [
        (whole(FRAME), true),
        (whole(FRAME + 1), false),
        (in_parts(MESSAGE), true),
        (in_parts(MESSAGE + 1), false),
        // More than the server itself puts together.
        (in_parts(MESSAGE + 2 * FRAME), false),
    ] {
        let mut client = connect(&server).await;
        for (kind, payload) in frames {
            send_frame(&mut client, kind, payload.as_bytes()).await;
        }
        if is_taken {
            assert_eq!(receive(&mut client).await, r#"{"type":"pong"}"#);
            continue;
        }
        let mut sent = Vec::new();
        client.read_to_end(&mut sent).await.unwrap();
        let reason = b"The message is too large";
        let close = [&[0x88, 2 + 24, 0x03, 0xf1], &reason[..]].concat();
        assert_eq!(sent, close);
    }

    // The header of a frame says it already.
    let mut client = connect(&server).await;
    let header = [&[WHOLE, 0x80 | 127], &u64::MAX.to_be_bytes()[..], &[0; 4]].concat();
    client.write_all(&header).await.unwrap();
    let mut sent = Vec::new();
    client.read_to_end(&mut sent).await.unwrap();
    assert_eq!(sent[..4], [0x88, 2 + 24, 0x03, 0xf1]);
}

/// The error of a socket of axum is known by its type, which has to be the one of the version
/// that axum has.
#[tokio::test]
async fn a_socket_of_axum_has_a_limit_too() {
    let handler = |upgrade: WebSocketUpgrade, protocol: GraphQLProtocol| async move {
        upgrade
            .protocols(["graphql-transport-ws"])
            .max_frame_size(1024)
            .on_upgrade(move |socket| {
                let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
                GraphQLWebSocket::new(socket, schema, protocol).serve()
            })
    };
    let (server, received) = mpsc::unbounded_channel();
    let app = Router::new().route("/ws", get(handler));
    tokio::spawn(async move { axum::serve(InMemory(received), app).await.unwrap() });
    let mut client = connect(&server).await;
    send(&mut client, &" ".repeat(1025)).await;
    let mut sent = Vec::new();
    client.read_to_end(&mut sent).await.unwrap();
    assert_eq!(sent[..4], [0x88, 2 + 24, 0x03, 0xf1]);
}

/// What follows a long frame is not lost, however the client cuts it up and wherever a
/// message ends. That holds for messages that are read together with a long one.
#[tokio::test]
async fn messages_around_a_long_one_arrive() {
    const BUFFER: usize = 256;
    let ping = |length: usize, kind: u8| {
        let mut payload = br#"{"type":"ping"}"#.to_vec();
        payload.resize(length, b' ');
        [
            &[kind, 0x80 | 126],
            &(length as u16).to_be_bytes()[..],
            &[0; 4],
            &payload,
        ]
        .concat()
    };
    // Six bytes of a ping frame, which the library answers itself, and in the middle of a
    // message.
    let alive = [0x89, 0x80, 0, 0, 0, 0];
    let bytes = [
        ping(20, 0x81),
        ping(5_000, 0x81),
        ping(20, 0x81),
        ping(255, 0x81),
        ping(257, 0x81),
        // Several parts, of which the long one is not the last.
        ping(3_000, 0x01),
        alive.to_vec(),
        vec![0x80, 0x80, 0, 0, 0, 0],
        ping(20, 0x81),
        ping(20, 0x81),
        ping(700, 0x81),
    ]
    .concat();
    for step in [1, 5, 250, 300, 5_100, bytes.len()] {
        let options = WebSocketOptions::default().read_buffer_size(BUFFER);
        let server = serve(service().options(options), 16 * 1024);
        let mut client = connect(&server).await;
        for part in bytes.chunks(step) {
            client.write_all(part).await.unwrap();
            tokio::task::yield_now().await;
        }
        let mut pongs = 0;
        while pongs < 9 {
            match client.read_u8().await.unwrap() {
                // The answer to the ping frame.
                0x8a => assert_eq!(client.read_u8().await.unwrap(), 0),
                0x81 => {
                    let mut text = vec![0; client.read_u8().await.unwrap().into()];
                    client.read_exact(&mut text).await.unwrap();
                    assert_eq!(text, br#"{"type":"pong"}"#);
                    pongs += 1;
                }
                kind => panic!("{kind:x} after {pongs}"),
            }
        }
    }
}

/// A long message goes out in frames that make up the same text.
#[tokio::test]
async fn a_long_message_is_sent_in_frames() {
    const FRAME: usize = 16 * 1024;
    let (ended, _has_ended) = mpsc::unbounded_channel();
    let schema = Schema::new(Query, EmptyMutation, Ending(ended)).unwrap();
    let server = serve(GraphQLSubscription::new(schema), 1024);
    let empty = r#"{"type":"next","id":"1","payload":{"data":{"long":""}}}"#.len();
    for text in [FRAME - 1, FRAME, FRAME + 1, 2 * FRAME, 5 * FRAME + 7] {
        let mut client = connect(&server).await;
        let length = text - empty;
        let ask = format!(
            r#"{{"type":"subscribe","id":"1","payload":{{"query":"subscription {{ long(length: {length}) }}"}}}}"#
        );
        send(&mut client, &ask).await;
        let mut message = Vec::new();
        let mut frames = 0;
        loop {
            let kind = client.read_u8().await.unwrap();
            assert_eq!(kind & 0x7f, u8::from(frames == 0));
            let length = match client.read_u8().await.unwrap() {
                126 => usize::from(client.read_u16().await.unwrap()),
                length => usize::from(length),
            };
            assert!(length <= FRAME);
            let at = message.len();
            message.resize(at + length, 0);
            client.read_exact(&mut message[at..]).await.unwrap();
            frames += 1;
            if kind & 0x80 != 0 {
                break;
            }
        }
        assert_eq!(frames, text.div_ceil(FRAME));
        let long = "a".repeat(length);
        let expected =
            format!(r#"{{"type":"next","id":"1","payload":{{"data":{{"long":"{long}"}}}}}}"#);
        assert!(message == expected.as_bytes());
        assert_eq!(
            receive(&mut client).await,
            r#"{"type":"complete","id":"1"}"#
        );
    }
}

/// Says on the channel when it ends.
struct Ending(mpsc::UnboundedSender<()>);

#[Subscription]
impl Ending {
    async fn silent(&self) -> impl Stream<Item = i32> + use<> {
        let ended = OnDrop(self.0.clone());
        stream::pending().map(move |value: i32| {
            let _ = &ended;
            value
        })
    }

    async fn long(&self, length: usize) -> impl Stream<Item = String> + use<> {
        stream::iter(["a".repeat(length)])
    }
}

struct OnDrop(mpsc::UnboundedSender<()>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// A client that takes nothing is let go, and one that is slow is not.
#[tokio::test(start_paused = true)]
async fn a_client_has_to_take_what_it_is_sent() {
    const LENGTH: usize = 1024 * 1024;
    const STEP: usize = 64 * 1024;
    let (ended, mut has_ended) = mpsc::unbounded_channel();
    let schema = Schema::new(Query, EmptyMutation, Ending(ended)).unwrap();
    let server = serve(GraphQLSubscription::new(schema), 1024);
    for is_slow in [false, true] {
        let mut client = connect(&server).await;
        for (id, query) in [(1, "silent"), (2, &*format!("long(length: {LENGTH})"))] {
            let query = format!("subscription {{ {query} }}");
            let ask =
                format!(r#"{{"type":"subscribe","id":"{id}","payload":{{"query":"{query}"}}}}"#);
            send(&mut client, &ask).await;
        }
        let start = Instant::now();
        if is_slow {
            let mut part = vec![0; STEP];
            for _ in 0..LENGTH / STEP {
                tokio::time::sleep(DEFAULT_WRITE_TIMEOUT * 9 / 10).await;
                client.read_exact(&mut part).await.unwrap();
                assert!(has_ended.try_recv().is_err());
            }
            client.shutdown().await.unwrap();
            client.read_to_end(&mut Vec::new()).await.unwrap();
            has_ended.recv().await.unwrap();
        } else {
            has_ended.recv().await.unwrap();
            // The socket has room for the first part, which may count as taken.
            let elapsed = start.elapsed();
            assert!((DEFAULT_WRITE_TIMEOUT..=DEFAULT_WRITE_TIMEOUT * 2).contains(&elapsed));
            let mut sent = Vec::new();
            client.read_to_end(&mut sent).await.unwrap();
            assert!(sent.len() < LENGTH);
        }
        assert_eq!(start.elapsed() < Duration::from_secs(61), !is_slow);
    }
}

/// How many bytes there are between the two sides, in each direction.
const ROOM: usize = 1024;

/// A ping frame with as much in it as one can have.
fn ping() -> Vec<u8> {
    [&[0x89, 0x80 | 125, 0, 0, 0, 0], &[b'x'; 125][..]].concat()
}

/// The socket of this crate and the one of axum, with these options.
fn both_sockets(options: &WebSocketOptions) -> [mpsc::UnboundedSender<DuplexStream>; 2] {
    let handler = move |upgrade: WebSocketUpgrade, protocol: GraphQLProtocol| async move {
        upgrade
            .protocols(["graphql-transport-ws"])
            .on_upgrade(move |socket| {
                let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
                GraphQLWebSocket::new(socket, schema, protocol).serve()
            })
    };
    let (streams, received) = mpsc::unbounded_channel();
    let app = Router::new()
        .route("/ws", get(handler))
        .layer(Extension(options.clone()));
    tokio::spawn(async move { axum::serve(InMemory(received), app).await.unwrap() });
    [serve(service().options(options.clone()), 1024), streams]
}

/// The answers to its pings wait in the server, which reads no more then.
#[tokio::test(start_paused = true)]
async fn a_client_that_only_sends_pings_takes_little_and_is_let_go() {
    const PINGS: usize = 20_000;
    /// What the server reads at once, and the answer that waits.
    const HELD: usize = 4 * 1024;
    let timeout = Duration::from_secs(10);
    for keepalive in [None, Some(DEFAULT_KEEPALIVE_INTERVAL)] {
        let options = WebSocketOptions::default()
            .keepalive_interval(keepalive)
            .write_timeout(timeout);
        for server in both_sockets(&options) {
            let mut client = connect_over(&server, ROOM).await;
            let start = Instant::now();
            let ping = ping();
            let mut sent = 0;
            // The server ends the connection, and nothing can be written then.
            while client.write_all(&ping).await.is_ok() {
                sent += ping.len();
                assert!(sent < PINGS * ping.len(), "the server reads without an end");
            }
            // Some is on its way in each direction.
            assert!(sent <= 2 * ROOM + HELD, "{sent} bytes were taken");
            assert!((timeout..=timeout * 2).contains(&start.elapsed()));
        }
    }
}

/// A client that takes the answers to its pings slowly gets all of them.
#[tokio::test(start_paused = true)]
async fn a_client_that_takes_the_answers_to_its_pings_slowly_stays() {
    const PINGS: usize = 1_000;
    let timeout = Duration::from_secs(10);
    for keepalive in [None, Some(DEFAULT_KEEPALIVE_INTERVAL)] {
        let options = WebSocketOptions::default()
            .keepalive_interval(keepalive)
            .write_timeout(timeout);
        for server in both_sockets(&options) {
            let client = connect_over(&server, ROOM).await;
            let (mut reader, mut writer) = tokio::io::split(client);
            let writes = tokio::spawn(async move {
                for _ in 0..PINGS {
                    writer.write_all(&ping()).await.unwrap();
                }
                writer
            });
            let pong = [&[0x8a, 125], &[b'x'; 125][..]].concat();
            let ask = br#"{"type":"ping"}"#;
            let ask = [&[0x81, ask.len() as u8], &ask[..]].concat();
            let mut answers = 0;
            let mut part = vec![0; ROOM];
            let mut received = Vec::new();
            while answers < PINGS {
                tokio::time::sleep(timeout * 9 / 10).await;
                let length = reader.read(&mut part).await.unwrap();
                assert!(length > 0, "the connection ended after {answers} answers");
                received.extend_from_slice(&part[..length]);
                loop {
                    if received.starts_with(&pong) {
                        received.drain(..pong.len());
                        answers += 1;
                    } else if received.starts_with(&ask) {
                        // The server asks whether the client is there.
                        received.drain(..ask.len());
                    } else {
                        break;
                    }
                }
            }
            assert_eq!(received, b"");
            let mut client = reader.unsplit(writes.await.unwrap());
            send(&mut client, r#"{"type":"ping"}"#).await;
            assert_eq!(receive(&mut client).await, r#"{"type":"pong"}"#);
        }
    }
}

/// A connection gives back what a long message took, of the client and of the server.
#[tokio::test]
async fn a_long_message_leaves_little() {
    const LENGTH: usize = 15 * 1024 * 1024;
    const FRAME: usize = 1024 * 1024;
    const REST: usize = 48 * 1024;
    let (ended, _has_ended) = mpsc::unbounded_channel();
    let schema = Schema::new(Query, EmptyMutation, Ending(ended)).unwrap();
    let server = serve(GraphQLSubscription::new(schema), 16 * 1024 * 1024);
    // What the connection in memory keeps itself is no part of it.
    let mut client = connect_over(&server, 8 * 1024).await;
    let query = format!("subscription {{ long(length: {LENGTH}) }}");
    let ask = format!(r#"{{"type":"subscribe","id":"1","payload":{{"query":"{query}"}}}}"#);
    let mut ping = br#"{"type":"ping"}"#.to_vec();
    ping.resize(LENGTH, b' ');
    let mut part = vec![0; 32 * 1024];
    let mut end = Vec::with_capacity(1024);

    let start = counting::Start::now();
    let messages = counting::Start::now();
    for _ in 0..3 {
        for (at, part) in ping.chunks(FRAME).enumerate() {
            let is_last = (at + 1) * FRAME >= LENGTH;
            let kind = u8::from(at == 0) | u8::from(is_last) << 7;
            send_frame(&mut client, kind, part).await;
        }
        assert_eq!(receive(&mut client).await, r#"{"type":"pong"}"#);
    }
    let kept = messages.cost().kept as usize;
    assert!(kept < REST, "{kept} bytes after long messages");

    for _ in 0..3 {
        send(&mut client, &ask).await;
        let mut rest = LENGTH;
        while rest > 0 {
            let most = rest.min(part.len());
            rest -= client.read(&mut part[..most]).await.unwrap();
        }
        send(&mut client, r#"{"type":"ping"}"#).await;
        end.clear();
        while !end.ends_with(br#"{"type":"pong"}"#) {
            end.push(client.read_u8().await.unwrap());
        }
    }
    let kept = start.cost().kept as usize;
    assert!(kept < REST, "{kept} bytes after long responses");
}

/// The server itself does not wait for its WebSockets when it stops.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_closes_its_connections() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let (ended, mut has_ended) = mpsc::unbounded_channel();
    let schema = Schema::new(Query, EmptyMutation, Ending(ended)).unwrap();
    let shutdown = Shutdown::default();
    let service =
        GraphQLSubscription::new(schema).options(WebSocketOptions::default().shutdown(&shutdown));
    let app = Router::new().route_service("/ws", service);
    let (streams, received) = mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(InMemory(received), app)
            .with_graceful_shutdown(async move {
                stopped.await.unwrap();
                shutdown.close(TIMEOUT).await;
            })
            .await
            .unwrap();
    });

    let mut idle = connect(&streams).await;
    let mut runs = connect(&streams).await;
    let ask = r#"{"type":"subscribe","id":"1","payload":{"query":"subscription { silent }"}}"#;
    send(&mut runs, ask).await;
    let start = Instant::now();
    stop.send(()).unwrap();
    let reason = b"The server is shutting down";
    let close = [&[0x88, 2 + 27, 0x03, 0xe9], &reason[..]].concat();
    for (client, after) in [(&mut idle, Duration::ZERO), (&mut runs, TIMEOUT)] {
        let mut sent = Vec::new();
        client.read_to_end(&mut sent).await.unwrap();
        assert_eq!(sent, close);
        assert!((after..after + Duration::from_secs(1)).contains(&start.elapsed()));
    }
    has_ended.recv().await.unwrap();
    server.await.unwrap();
}

/// The response does not fit between the two sides, so there is no socket yet.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_waits_for_a_connection_that_was_accepted() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let shutdown = Shutdown::default();
    let (accepted, mut was_accepted) = mpsc::unbounded_channel();
    let service = service()
        .options(WebSocketOptions::default().shutdown(&shutdown))
        .request_data(move |_, _| accepted.send(()).unwrap());
    let server = serve(service, 1024);
    let (mut client, stream) = duplex(16);
    server.send(stream).unwrap();
    client.write_all(REQUEST.as_bytes()).await.unwrap();
    was_accepted.recv().await.unwrap();
    let start = Instant::now();
    shutdown.close(TIMEOUT).await;
    assert_eq!(start.elapsed(), TIMEOUT);
}

/// A handler that upgrades the connection itself has the checks and the options as well.
#[tokio::test]
async fn a_handler_refuses_what_the_options_do() {
    let shutdown = Shutdown::default();
    let options = WebSocketOptions::default().shutdown(&shutdown);
    let extract = async |origin: &str, protocol: &str| {
        let request = Request::builder()
            .header("host", "api.example")
            .header("origin", origin)
            .header("sec-websocket-protocol", protocol)
            .extension(options.clone());
        let mut parts = request.body(()).unwrap().into_parts().0;
        let protocol = GraphQLProtocol::from_request_parts(&mut parts, &()).await;
        protocol.map_err(|refused| refused.into_response().status().as_u16())
    };
    let own = "https://api.example";
    let accepted = extract(own, "graphql-ws").await.unwrap();
    let refused = extract("https://app.example", "graphql-ws").await;
    assert_eq!(refused.unwrap_err(), 403);
    assert_eq!(extract(own, "other").await.unwrap_err(), 400);
    let mut closed = shutdown.close(Duration::from_secs(10));
    assert!(futures_util::poll!(&mut closed).is_pending());
    assert_eq!(extract(own, "graphql-ws").await.unwrap_err(), 503);
    drop(accepted);
    closed.await;
}
