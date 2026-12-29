// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What becomes of a response in parts when its client does not take it.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, serve::Listener};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, Object, Schema, Subscription,
    http::{DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, RequestOptions, Shutdown},
};
use graphql_turbo_axum::GraphQL;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    sync::{mpsc, oneshot},
    time::Instant,
};

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

/// Counts the subscriptions that run.
struct Events(Arc<AtomicUsize>);

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[Subscription]
impl Events {
    /// One event, and nothing more.
    async fn one(&self) -> impl Stream<Item = String> + use<> {
        self.events(stream::iter(["one".to_owned()]).chain(stream::pending()))
    }

    /// Without an end.
    async fn long(&self) -> impl Stream<Item = String> + use<> {
        self.events(stream::repeat("long".repeat(4 * 1024)))
    }
}

impl Events {
    fn events<S: Stream<Item = String>>(&self, events: S) -> impl Stream<Item = String> + use<S> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let running = Running(self.0.clone());
        events.map(move |event| {
            let _ = &running;
            event
        })
    }
}

/// Sends the request for a subscription, and reads up to its first part.
async fn subscribe(client: &mut DuplexStream, query: &str) {
    let body = format!(r#"{{"query":"subscription {{ {query} }}"}}"#);
    let request = format!(
        "POST /graphql HTTP/1.1
host: localhost
content-type: application/json
\
         accept: multipart/mixed;boundary=graphql;subscriptionSpec=1.0
\
         content-length: {}

{body}",
        body.len()
    );
    client.write_all(request.as_bytes()).await.unwrap();
    read_until(client, r#"{"payload":"#).await;
}

/// All that comes up to this text.
async fn read_until(client: &mut DuplexStream, end: &str) -> String {
    let mut read = Vec::new();
    while !read.ends_with(end.as_bytes()) {
        assert!(read.len() < 4 * 1024, "{end} does not come");
        read.push(client.read_u8().await.expect("the connection ended"));
    }
    String::from_utf8(read).unwrap()
}

const A_MOMENT: Duration = Duration::from_millis(10);

/// A connection in memory.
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

/// A client of a server of its own.
fn connect(service: GraphQL) -> DuplexStream {
    let app = Router::new().route_service("/graphql", service);
    let (streams, received) = mpsc::unbounded_channel();
    tokio::spawn(async move { axum::serve(InMemory(received), app).await.unwrap() });
    let (client, server) = duplex(64 * 1024);
    streams.send(server).unwrap();
    client
}

fn service() -> (GraphQL, Arc<AtomicUsize>) {
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Events(running.clone())).unwrap();
    (GraphQL::new(schema), running)
}

#[tokio::test(start_paused = true)]
async fn a_client_that_leaves_ends_its_subscription() {
    let (service, running) = service();
    let mut client = connect(service);
    subscribe(&mut client, "one").await;
    assert_eq!(running.load(Ordering::SeqCst), 1);
    drop(client);
    tokio::time::sleep(A_MOMENT).await;
    assert_eq!(running.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_reads_no_more_ends_its_subscription() {
    let (service, running) = service();
    let mut client = connect(service);
    subscribe(&mut client, "long").await;
    tokio::time::sleep(DEFAULT_WRITE_TIMEOUT - A_MOMENT).await;
    assert_eq!(running.load(Ordering::SeqCst), 1);
    tokio::time::sleep(DEFAULT_WRITE_TIMEOUT + A_MOMENT * 2).await;
    assert_eq!(running.load(Ordering::SeqCst), 0);
    drop(client);
}

#[tokio::test(start_paused = true)]
async fn a_subscription_without_events_goes_on() {
    let (service, running) = service();
    let mut client = connect(service);
    subscribe(&mut client, "one").await;
    for _ in 0..5 {
        read_until(&mut client, "{}").await;
        tokio::time::sleep(DEFAULT_KEEPALIVE_INTERVAL - A_MOMENT).await;
        assert_eq!(running.load(Ordering::SeqCst), 1);
    }
}

/// The server waits for its requests when it stops, and a subscription is one.
#[tokio::test(start_paused = true)]
async fn a_server_that_stops_ends_its_subscriptions() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let shutdown = Shutdown::default();
    let (service, running) = service();
    let service = service.options(RequestOptions::default().shutdown(&shutdown));
    let app = Router::new().route_service("/graphql", service);
    let (streams, received) = mpsc::unbounded_channel();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(InMemory(received), app)
            .with_graceful_shutdown(async move {
                stopped.await.unwrap();
                shutdown.close(TIMEOUT).await;
            })
            .await
            .unwrap();
    });
    let (mut client, stream) = duplex(64 * 1024);
    streams.send(stream).unwrap();
    subscribe(&mut client, "one").await;
    tokio::time::sleep(A_MOMENT).await;

    let start = Instant::now();
    stop.send(()).unwrap();
    let mut rest = String::new();
    client.read_to_string(&mut rest).await.unwrap();
    assert!((TIMEOUT..TIMEOUT + A_MOMENT).contains(&start.elapsed()));
    let last = r#"{"payload":null,"errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}"#;
    assert!(rest.contains(last), "{rest}");
    assert!(rest.ends_with("--\r\n\r\n0\r\n\r\n"), "{rest}");
    assert_eq!(running.load(Ordering::SeqCst), 0);
    server.await.unwrap();
}
