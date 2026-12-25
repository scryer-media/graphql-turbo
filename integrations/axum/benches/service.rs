//! How many instructions and allocations a request takes on its way through the
//! service, and an event through a WebSocket, beside what the schema alone takes
//! for the same request. There is no server: that part is not this library's.
//!
//! ```sh
//! cargo bench -p graphql-turbo-axum --features ws --bench service
//! ```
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
    http::{HeaderValue, Method, Request as HttpRequest, Response as HttpResponse, header},
};
use bytes::Bytes;
use futures_util::{FutureExt, Sink, Stream, stream};
use graphql_turbo::{EmptyMutation, Object, Request, Schema, SimpleObject, Subscription};
use graphql_turbo_axum::{GraphQL, GraphQLProtocol, GraphQLWebSocket};
use http_body_util::BodyExt;
use tower_service::Service;

struct Query;

#[derive(SimpleObject)]
struct Row {
    id: i32,
    name: String,
}

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn rows(&self, first: i32) -> Vec<Row> {
        let row = |id| Row {
            id,
            name: "a row".to_string(),
        };
        (0..first).map(row).collect()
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

fn protocol() -> GraphQLProtocol {
    let request = HttpRequest::builder().header("sec-websocket-protocol", "graphql-transport-ws");
    let mut parts = request.body(()).unwrap().into_parts().0;
    let protocol = GraphQLProtocol::from_request_parts(&mut parts, &()).now_or_never();
    protocol.unwrap().unwrap()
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
}
