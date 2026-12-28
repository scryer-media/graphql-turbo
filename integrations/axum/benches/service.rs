// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many instructions and allocations a request takes on its way through the
//! service, and an event through a WebSocket, beside what the schema alone takes
//! for the same request. There is no server: that part is not this library's.
//!
//! ```sh
//! cargo bench -p graphql-turbo-axum --features ws --bench service
//! ```
//!
//! With `--features ws,tracing,graphql-turbo/tracing`, there are also the requests of a schema with the
//! extension `Tracing`, for a subscriber that takes nothing, the level `INFO`, or
//! all levels. The subscriber does nothing with what it is told.
//!
//! With the name of a case, that one runs over and over, for a profiler.

#[path = "../../../tests/support/counting.rs"]
#[allow(dead_code)]
mod counting;

use std::{
    hint::black_box,
    pin::Pin,
    task::{Context, Poll},
};

use axum::{
    Error,
    body::Body,
    extract::{FromRequestParts, ws::Message},
    http::{
        HeaderName, HeaderValue, Method, Request as HttpRequest, Response as HttpResponse, Uri,
        header,
    },
};
use bytes::Bytes;
use futures_util::{FutureExt, Sink, Stream, stream};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Request, Schema, SimpleObject, Subscription,
    Variables,
    http::RequestOptions,
    persisted_queries::{PersistedQueries, QueryHash},
    value,
};
use graphql_turbo_axum::{GraphQL, GraphQLProtocol, GraphQLWebSocket};
use http_body_util::BodyExt;
use tower_service::Service;

struct Query;

#[derive(SimpleObject)]
struct Row {
    id: i32,
    name: String,
}

fn rows(first: i32) -> Vec<Row> {
    let row = |id| Row {
        id,
        name: "a row".to_string(),
    };
    (0..first).map(row).collect()
}

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn rows(&self, first: i32) -> Vec<Row> {
        rows(first)
    }
}

struct Cached;

#[Object]
impl Cached {
    #[graphql(cache_control(max_age = 60))]
    async fn value(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn rows(&self, first: i32) -> Vec<Row> {
        rows(first)
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter(0..)
    }
}

const SMALL: &str = r#"{"query":"{ value }"}"#;
const ROWS: &str = r#"{"operationName":"Rows","query":"query Rows($first: Int!) { rows(first: $first) { id name } }","variables":{"first":50}}"#;

/// As a browser sends one.
fn request(body: &'static str) -> HttpRequest<Body> {
    let mut request = HttpRequest::new(Body::from(Bytes::from_static(body.as_bytes())));
    *request.method_mut() = Method::POST;
    for (name, value) in [
        (header::HOST, "localhost:8000"),
        (header::CONTENT_TYPE, "application/json"),
        (header::ACCEPT, "application/json, multipart/mixed"),
        (header::ACCEPT_LANGUAGE, "en-US,en;q=0.5"),
        (header::ACCEPT_ENCODING, "gzip, deflate, br, zstd"),
        (header::ORIGIN, "http://localhost:3000"),
        (
            header::USER_AGENT,
            "Mozilla/5.0 (X11; Linux x86_64; rv:140.0)",
        ),
    ] {
        let value = HeaderValue::from_static(value);
        request.headers_mut().insert(name, value);
    }
    request
}

/// The query of [`ROWS`], and the parameters that name it by its hash.
const LISTED: &str = "query Rows($first: Int!) { rows(first: $first) { id name } }";

/// Without a variable, a name or anything else beside the hash.
const LISTED_SMALL: &str = "{ value }";

fn by_hash(query: &str, others: &str) -> Uri {
    let hash = QueryHash::of(query);
    format!(
        "/?extensions=%7B%22persistedQuery%22%3A%7B%22version%22%3A1%2C%22sha256Hash%22%3A%22{hash}%22%7D%7D{others}"
    )
    .parse()
    .unwrap()
}

/// As a client sends one that asks for a query by its hash.
fn get(uri: &Uri) -> HttpRequest<Body> {
    let mut request = request("");
    *request.method_mut() = Method::GET;
    *request.uri_mut() = uri.clone();
    let preflight = HeaderName::from_static("apollo-require-preflight");
    let headers = request.headers_mut();
    headers.remove(header::CONTENT_TYPE);
    headers.insert(preflight, HeaderValue::from_static("true"));
    request
}

fn read(response: HttpResponse<Body>) -> Bytes {
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().now_or_never();
    body.unwrap().unwrap().to_bytes()
}

/// Prints the least that `run` takes, without what `prepare` does.
fn measure<T>(name: &str, mut prepare: impl FnMut() -> T, mut run: impl FnMut(T)) {
    const TIMES: u64 = 1_000;
    if let Some(only) = std::env::args().skip(1).find(|arg| !arg.starts_with('-')) {
        while only == name {
            run(prepare());
        }
        return;
    }
    let mut best = [u64::MAX; 3];
    for _ in 0..20 {
        let inputs: Vec<T> = (0..TIMES).map(|_| prepare()).collect();
        let start = counting::Start::now();
        inputs.into_iter().for_each(&mut run);
        let cost = start.cost();
        let now = [cost.instructions, cost.allocations, cost.bytes];
        best = std::array::from_fn(|at| best[at].min(now[at] / TIMES));
    }
    let [instructions, allocations, bytes] = best;
    println!(
        "{name:>16} | {instructions:>7} instructions | {allocations:>4} allocations | {bytes:>6} bytes"
    );
}

const EVENTS: usize = 1_000;

/// A client that subscribes, takes [`EVENTS`] and goes.
struct Client {
    messages: std::array::IntoIter<&'static str, 2>,
    events: usize,
}

impl Stream for Client {
    type Item = Result<Message, Error>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.messages.next() {
            Some(message) => Poll::Ready(Some(Ok(Message::Text(message.into())))),
            None if self.events >= EVENTS => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}

impl Sink<Message> for Client {
    type Error = Error;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Error> {
        black_box(message);
        self.events += 1;
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }
}

fn variables(first: i32) -> Variables {
    Variables::from_value(value!({ "first": first }))
}

fn protocol() -> GraphQLProtocol {
    let request = HttpRequest::builder().header("sec-websocket-protocol", "graphql-transport-ws");
    let mut parts = request.body(()).unwrap().into_parts().0;
    let protocol = GraphQLProtocol::from_request_parts(&mut parts, &()).now_or_never();
    protocol.unwrap().unwrap()
}

#[cfg(feature = "tracing")]
mod traced {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use graphql_turbo::extensions::{TellOptions, Tracing};
    use tracing::{
        Event, Metadata, Subscriber,
        level_filters::LevelFilter,
        span::{Attributes, Id, Record},
    };

    use super::*;

    const LEVELS: [(&str, LevelFilter); 3] = [
        ("off", LevelFilter::OFF),
        ("INFO", LevelFilter::INFO),
        ("TRACE", LevelFilter::TRACE),
    ];

    /// Which of [`LEVELS`] it takes.
    static TAKES: AtomicUsize = AtomicUsize::new(0);

    struct Sink;

    impl Subscriber for Sink {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            *metadata.level() <= LEVELS[TAKES.load(Ordering::Relaxed)].1
        }

        fn max_level_hint(&self) -> Option<LevelFilter> {
            Some(LEVELS[TAKES.load(Ordering::Relaxed)].1)
        }

        fn new_span(&self, span: &Attributes<'_>) -> Id {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            black_box(span);
            Id::from_u64(NEXT.fetch_add(1, Ordering::Relaxed))
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &Event<'_>) {
            black_box(event);
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    pub fn run() {
        let build = || Schema::build(Query, EmptyMutation, Events);
        let plain = build().finish().unwrap();
        let schema = build().extension(Tracing).finish().unwrap();
        let all = Tracing::with_options(TellOptions::new().with_scalars(true));
        let all = build().extension(all).finish().unwrap();
        let ask = |name: String, schema: &Schema<_, _, _>| {
            measure(
                &name,
                || graphql_turbo::json::from_str::<Request>(ROWS).unwrap(),
                |request| {
                    let response = schema.execute(request).now_or_never().unwrap();
                    black_box(response.into_json_text());
                },
            );
        };
        ask("rows, no Tracing".to_string(), &plain);
        ask("rows, no one".to_string(), &schema);
        tracing::subscriber::set_global_default(Sink).unwrap();
        for (level, (name, _)) in LEVELS.iter().enumerate() {
            TAKES.store(level, Ordering::Relaxed);
            tracing::callsite::rebuild_interest_cache();
            ask(format!("rows, {name}"), &schema);
        }
        ask("scalars, TRACE".to_string(), &all);
    }
}

fn main() {
    // For the timer of a connection.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let schema = Schema::new(Query, EmptyMutation, Events).unwrap();
    for (name, body) in [("small", SMALL), ("rows", ROWS)] {
        measure(
            &format!("{name}, schema"),
            || graphql_turbo::json::from_str::<Request>(body).unwrap(),
            |request| {
                let response = schema.execute(request).now_or_never().unwrap();
                black_box(response.into_json_text());
            },
        );
        // What nobody can do without: the body, the request in it, an answer.
        measure(
            &format!("{name}, no schema"),
            || request(body),
            |request| {
                let body = request.into_body().collect().now_or_never();
                let body = body.unwrap().unwrap().to_bytes();
                black_box(graphql_turbo::json::from_slice::<Request>(&body).unwrap());
                let mut response = HttpResponse::new(Body::from(body));
                let json = HeaderValue::from_static("application/json");
                response.headers_mut().insert(header::CONTENT_TYPE, json);
                black_box(read(response));
            },
        );
        let mut service = GraphQL::new(schema.clone());
        measure(
            &format!("{name}, service"),
            || request(body),
            |request| {
                let response = service.call(request).now_or_never().unwrap().unwrap();
                black_box(read(response));
            },
        );
    }
    let cached = Schema::build(Cached, EmptyMutation, EmptySubscription)
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()
        .unwrap();
    for register in [
        Request::new(LISTED).variables(variables(50)),
        Request::new(LISTED_SMALL),
    ] {
        let hash = QueryHash::of(&register.query).to_string();
        let mut register = register;
        register.extensions.insert(
            "persistedQuery".to_string(),
            value!({ "version": 1, "sha256Hash": hash }),
        );
        let response = cached.execute(register).now_or_never().unwrap();
        assert!(response.is_ok(), "{:?}", response.errors);
    }
    let uri = by_hash(
        LISTED,
        "&operationName=Rows&variables=%7B%22first%22%3A50%7D",
    );
    let small = by_hash(LISTED_SMALL, "");
    measure(
        "text, schema",
        || Request::new(LISTED).variables(variables(50)),
        |request| {
            let response = cached.execute(request).now_or_never().unwrap();
            black_box(response.into_json_text());
        },
    );
    let mut service = GraphQL::new(cached.clone());
    measure(
        "hash, service",
        || get(&uri),
        |request| {
            let response = service.call(request).now_or_never().unwrap().unwrap();
            black_box(read(response));
        },
    );
    measure(
        "small hash",
        || get(&small),
        |request| {
            let response = service.call(request).now_or_never().unwrap().unwrap();
            black_box(read(response));
        },
    );
    let mut service = service.options(RequestOptions::default().conditional_get(true));
    measure(
        "small, tagged",
        || get(&small),
        |request| {
            let response = service.call(request).now_or_never().unwrap().unwrap();
            black_box(read(response));
        },
    );
    measure(
        "hash, tagged",
        || get(&uri),
        |request| {
            let response = service.call(request).now_or_never().unwrap().unwrap();
            black_box(read(response));
        },
    );
    let response = service.call(get(&uri)).now_or_never().unwrap().unwrap();
    let tag = response.headers()[header::ETAG].clone();
    measure(
        "hash, unchanged",
        || {
            let mut request = get(&uri);
            request
                .headers_mut()
                .insert(header::IF_NONE_MATCH, tag.clone());
            request
        },
        |request| {
            let response = service.call(request).now_or_never().unwrap().unwrap();
            assert_eq!(response.status(), 304);
            black_box(response);
        },
    );
    let client = || {
        let messages = [
            r#"{"type":"connection_init"}"#,
            r#"{"type":"subscribe","id":"1","payload":{"query":"subscription { numbers }"}}"#,
        ];
        let events = 0;
        let client = Client {
            messages: messages.into_iter(),
            events,
        };
        (client, protocol())
    };
    measure("1000 events", client, |(client, protocol)| {
        let connection = GraphQLWebSocket::new(client, schema.clone(), protocol);
        connection.serve().now_or_never().unwrap();
    });
    #[cfg(feature = "tracing")]
    traced::run();
}
