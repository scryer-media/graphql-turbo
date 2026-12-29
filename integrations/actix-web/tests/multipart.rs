// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What becomes of a response in parts when its client does not take it.

use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use actix_http::{HttpService, Request};
use actix_web::{
    App,
    dev::{Service, ServiceFactory, fn_service},
    test, web,
};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, Object, Schema, Subscription,
    http::{DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, RequestOptions, Shutdown},
};
use graphql_turbo_actix_web::GraphQL;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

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

/// A client of a server of its own, which lets a client close only its side or not.
async fn connect(handler: GraphQL, allow_half_closed: bool) -> DuplexStream {
    let app = App::new().service(web::resource("/graphql").to(handler));
    let app = Rc::new(test::init_service(app).await);
    let service = fn_service(move |request: Request| {
        let app = app.clone();
        async move { app.call(request).await }
    });
    let http = HttpService::build()
        .h1_allow_half_closed(allow_half_closed)
        .h1(service);
    let connections = http.new_service(()).await.unwrap();
    let (client, server) = duplex(64 * 1024);
    actix_rt::spawn(async move {
        // It ends with an error if the client is gone.
        let _ = connections.call((server, None)).await;
    });
    client
}

fn handler() -> (GraphQL, Arc<AtomicUsize>) {
    let running = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Events(running.clone())).unwrap();
    (GraphQL::new(schema), running)
}

/// actix-web looks at a client that left only when it writes again, unless it is told that
/// one that closes its side is gone.
#[actix_rt::test]
async fn a_client_that_leaves_ends_its_subscription() {
    tokio::time::pause();
    for allow_half_closed in [false, true] {
        let (handler, running) = handler();
        let mut client = connect(handler, allow_half_closed).await;
        subscribe(&mut client, "one").await;
        assert_eq!(running.load(Ordering::SeqCst), 1);
        drop(client);
        tokio::time::sleep(A_MOMENT).await;
        assert_eq!(
            running.load(Ordering::SeqCst),
            usize::from(allow_half_closed)
        );
        tokio::time::sleep(DEFAULT_KEEPALIVE_INTERVAL * 2).await;
        assert_eq!(running.load(Ordering::SeqCst), 0);
    }
}

#[actix_rt::test]
async fn a_client_that_reads_no_more_ends_its_subscription() {
    tokio::time::pause();
    let (handler, running) = handler();
    let mut client = connect(handler, true).await;
    subscribe(&mut client, "long").await;
    tokio::time::sleep(DEFAULT_WRITE_TIMEOUT - A_MOMENT).await;
    assert_eq!(running.load(Ordering::SeqCst), 1);
    tokio::time::sleep(DEFAULT_WRITE_TIMEOUT + A_MOMENT * 2).await;
    assert_eq!(running.load(Ordering::SeqCst), 0);
    drop(client);
}

#[actix_rt::test]
async fn a_server_that_stops_ends_its_subscriptions() {
    const TIMEOUT: Duration = Duration::from_secs(10);
    tokio::time::pause();
    let shutdown = Shutdown::default();
    let (handler, running) = handler();
    let handler = handler.options(RequestOptions::default().shutdown(&shutdown));
    let mut client = connect(handler, true).await;
    subscribe(&mut client, "one").await;
    tokio::time::sleep(A_MOMENT).await;

    let start = tokio::time::Instant::now();
    shutdown.close(TIMEOUT).await;
    assert_eq!(start.elapsed(), TIMEOUT);
    assert_eq!(running.load(Ordering::SeqCst), 0);
    let end = read_until(&mut client, "0\r\n\r\n").await;
    let last = r#"{"payload":null,"errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}"#;
    assert!(end.contains(last), "{end}");
}
