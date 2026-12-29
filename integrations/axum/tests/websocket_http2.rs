// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A WebSocket as a stream of an HTTP/2 connection, beside other requests on it.

#![cfg(feature = "ws")]

use std::{future::Future, time::Duration};

use axum::{Router, extract::WebSocketUpgrade, http::Request, routing::any, serve::Listener};
use bytes::{Buf, Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, Object, Schema, Subscription,
    http::{ALL_WEBSOCKET_PROTOCOLS, RequestOptions},
};
use graphql_turbo_axum::{
    GraphQL, GraphQLOptions, GraphQLProtocol, GraphQLSubscription, GraphQLWebSocket,
};
use h2::{Reason, RecvStream, SendStream, client::SendRequest, ext::Protocol};
use tokio::{
    io::{DuplexStream, duplex},
    sync::mpsc,
};

/// The most bytes of a message.
const MOST: usize = 4 * 1024;

/// The service of this crate, and a handler that has axum accept the socket.
const PATHS: [&str; 2] = ["/ws", "/own"];

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        7
    }
}

/// Says so when it is dropped.
struct Running(mpsc::UnboundedSender<()>);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

struct Events(mpsc::UnboundedSender<()>);

#[Subscription]
impl Events {
    async fn two(&self) -> impl Stream<Item = i32> {
        stream::iter(1..=2)
    }

    /// One event, and nothing after it.
    async fn endless(&self) -> impl Stream<Item = i32> + use<> {
        let running = Running(self.0.clone());
        stream::iter([1]).chain(stream::pending()).map(move |n| {
            let _running = &running;
            n
        })
    }
}

/// One connection in memory.
struct Once(Option<DuplexStream>);

impl Listener for Once {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (DuplexStream, ()) {
        match self.0.take() {
            Some(stream) => (stream, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What has to come. The clock is paused, so it stands still while anything happens.
async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(5);
    let Ok(done) = tokio::time::timeout(limit, future).await else {
        panic!("there is no {what}");
    };
    done
}

/// A client with a connection of its own, and what says that a subscription was dropped.
async fn connect() -> (SendRequest<Bytes>, mpsc::UnboundedReceiver<()>) {
    let (dropped, ended) = mpsc::unbounded_channel();
    let schema = Schema::new(Query, EmptyMutation, Events(dropped)).unwrap();
    let own = schema.clone();
    let handler = move |protocol: GraphQLProtocol, upgrade: WebSocketUpgrade| {
        let options = RequestOptions::default().max_json_size(MOST);
        async move {
            upgrade
                .protocols(ALL_WEBSOCKET_PROTOCOLS)
                .on_upgrade(move |socket| {
                    GraphQLWebSocket::new(socket, own, protocol)
                        .request_options(&options)
                        .serve()
                })
        }
    };
    let app = Router::new()
        .route_service("/ws", GraphQLSubscription::new(schema.clone()))
        .route("/own", any(handler))
        .route_service("/graphql", GraphQL::new(schema))
        .layer(GraphQLOptions(
            RequestOptions::default().max_json_size(MOST),
        ));
    let (client, server) = duplex(64 * 1024);
    tokio::spawn(async move { axum::serve(Once(Some(server)), app).await.unwrap() });
    let (client, connection) = soon("connection", h2::client::handshake(client))
        .await
        .unwrap();
    tokio::spawn(connection);
    (client, ended)
}

struct Socket {
    outgoing: SendStream<Bytes>,
    incoming: RecvStream,
    received: BytesMut,
}

impl Socket {
    /// Opens a WebSocket on the connection.
    async fn open(client: &SendRequest<Bytes>, path: &str) -> Self {
        // The settings of the server say that there are such requests. An answer to any
        // request comes after them.
        assert_eq!(ask(client).await, r#"{"data":{"value":7}}"#);
        assert!(client.is_extended_connect_protocol_enabled());
        let request = Request::builder()
            .method("CONNECT")
            .uri(format!("http://localhost{path}"))
            .extension(Protocol::from_static("websocket"))
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", "graphql-transport-ws")
            .body(())
            .unwrap();
        let mut client = client.clone().ready().await.unwrap();
        let (response, outgoing) = client.send_request(request, false).unwrap();
        let response = soon("answer to CONNECT", response).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let headers = response.headers();
        assert_eq!(headers["sec-websocket-protocol"], "graphql-transport-ws");
        assert!(!headers.contains_key("sec-websocket-accept"));
        assert!(!headers.contains_key("upgrade"));
        let mut socket = Self {
            outgoing,
            incoming: response.into_body(),
            received: BytesMut::new(),
        };
        socket.send(r#"{"type":"connection_init"}"#);
        assert_eq!(socket.text().await, r#"{"type":"connection_ack"}"#);
        socket
    }

    fn send(&mut self, text: &str) {
        self.send_frame(0x81, text.as_bytes());
    }

    fn send_frame(&mut self, kind: u8, payload: &[u8]) {
        let length = (payload.len() as u64).to_be_bytes();
        // The mask is of zeros, which changes nothing.
        let frame = [&[kind, 0x80 | 127], &length[..], &[0; 4], payload].concat();
        self.outgoing.send_data(frame.into(), false).unwrap();
    }

    async fn read(&mut self, length: usize) -> Bytes {
        while self.received.len() < length {
            let data = soon("frame", self.incoming.data()).await;
            let data = data.expect("the server ended the stream").unwrap();
            let flow = self.incoming.flow_control();
            flow.release_capacity(data.len()).unwrap();
            self.received.extend_from_slice(&data);
        }
        self.received.split_to(length).freeze()
    }

    /// The kind of the next frame, which is a short one, and what is in it.
    async fn frame(&mut self) -> (u8, Bytes) {
        let head = self.read(2).await;
        assert!(head[1] < 126);
        (head[0], self.read(usize::from(head[1])).await)
    }

    async fn text(&mut self) -> String {
        let (kind, payload) = self.frame().await;
        assert_eq!(kind, 0x81);
        String::from_utf8(payload.to_vec()).unwrap()
    }

    fn subscribe(&mut self, id: &str, field: &str) {
        self.send(&format!(
            r#"{{"id":"{id}","type":"subscribe","payload":{{"query":"subscription {{ {field} }}"}}}}"#
        ));
    }
}

fn next(id: &str, field: &str, n: i32) -> String {
    format!(r#"{{"type":"next","id":"{id}","payload":{{"data":{{"{field}":{n}}}}}}}"#)
}

/// The answer to an ordinary query on the connection.
async fn ask(client: &SendRequest<Bytes>) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("http://localhost/graphql")
        .header("content-type", "application/json")
        .body(())
        .unwrap();
    let mut client = client.clone().ready().await.unwrap();
    let (response, mut outgoing) = client.send_request(request, false).unwrap();
    let query = Bytes::from_static(br#"{"query":"{ value }"}"#);
    outgoing.send_data(query, true).unwrap();
    let response = soon("answer to a query", response).await.unwrap();
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let mut text = Vec::new();
    while let Some(data) = soon("body", body.data()).await {
        text.extend_from_slice(&data.unwrap());
    }
    String::from_utf8(text).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_subscription_and_a_ping() {
    for path in PATHS {
        let (client, _ended) = connect().await;
        let mut socket = Socket::open(&client, path).await;
        socket.subscribe("a", "two");
        assert_eq!(socket.text().await, next("a", "two", 1));
        assert_eq!(socket.text().await, next("a", "two", 2));
        assert_eq!(socket.text().await, r#"{"type":"complete","id":"a"}"#);
        socket.send(r#"{"type":"ping"}"#);
        assert_eq!(socket.text().await, r#"{"type":"pong"}"#);
        socket.send_frame(0x89, b"are you there");
        let pong = (0x8a, Bytes::from_static(b"are you there"));
        assert_eq!(socket.frame().await, pong);
    }
}

#[tokio::test(start_paused = true)]
async fn two_sockets_and_a_query_on_one_connection() {
    for path in PATHS {
        let (client, mut ended) = connect().await;
        let mut one = Socket::open(&client, path).await;
        let mut other = Socket::open(&client, path).await;
        one.subscribe("a", "endless");
        other.subscribe("a", "endless");
        assert_eq!(one.text().await, next("a", "endless", 1));
        assert_eq!(other.text().await, next("a", "endless", 1));
        assert_eq!(ask(&client).await, r#"{"data":{"value":7}}"#);

        // The end of one is not that of the other.
        one.outgoing.send_reset(Reason::CANCEL);
        soon("end of the first", ended.recv()).await.unwrap();
        other.subscribe("b", "two");
        assert_eq!(other.text().await, next("b", "two", 1));
        assert!(ended.try_recv().is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_that_is_too_long_closes_the_socket_alone() {
    for path in PATHS {
        let (client, mut ended) = connect().await;
        let mut socket = Socket::open(&client, path).await;
        socket.subscribe("a", "endless");
        assert_eq!(socket.text().await, next("a", "endless", 1));
        socket.send(&"x".repeat(MOST + 1));
        let (kind, mut reason) = socket.frame().await;
        assert_eq!((kind, reason.get_u16()), (0x88, 1009), "{path}");
        soon("end of the subscription", ended.recv()).await.unwrap();
        assert_eq!(ask(&client).await, r#"{"data":{"value":7}}"#);
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_that_ends_the_stream_ends_its_subscriptions() {
    for path in PATHS {
        let (client, mut ended) = connect().await;
        let mut socket = Socket::open(&client, path).await;
        socket.subscribe("a", "endless");
        assert_eq!(socket.text().await, next("a", "endless", 1));
        assert!(ended.try_recv().is_err());
        socket.outgoing.send_data(Bytes::new(), true).unwrap();
        soon("end of the subscription", ended.recv()).await.unwrap();
        assert_eq!(ask(&client).await, r#"{"data":{"value":7}}"#);
    }
}
