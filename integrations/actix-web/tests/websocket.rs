// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a client sends over a WebSocket.

#![cfg(feature = "ws")]

use std::{
    future::poll_fn,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use actix_web::{
    App, FromRequest, HttpRequest,
    body::MessageBody,
    dev,
    test::{self, TestRequest},
    web::{self, Bytes, Payload},
};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    Context, Data, EmptyMutation, EmptySubscription, Object, Schema, Subscription, Value,
    http::{OriginPolicy, RequestOptions},
};
use graphql_turbo_actix_web::GraphQLSubscription;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn users(&self, ctx: &Context<'_>) -> Vec<String> {
        let user = |user: &User| user.0.clone();
        let all = [
            ctx.data_opt().map(user),
            ctx.data_opt().map(|of: &Session| of.0.clone()),
        ];
        all.into_iter().flatten().collect()
    }
}

struct User(String);

struct Session(String);

const TEXT: u8 = 1;
const BINARY: u8 = 2;
const CONTINUATION: u8 = 0;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const LAST: u8 = 0x80;

/// A frame of a client. Its mask is of zeros, which changes nothing.
fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let length = (payload.len() as u64).to_be_bytes();
    let mask = [0; 4];
    match payload.len() {
        0..=0xffff => [&[kind, 0x80 | 126], &length[6..], &mask, payload].concat(),
        _ => [&[kind, 0x80 | 127], &length[..], &mask, payload].concat(),
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

/// The first frame of the answer to what a client sends, which is a short one.
async fn answer(sent: Vec<u8>) -> (u8, String) {
    let mut answers = answers(
        &GraphQLSubscription::new(schema()),
        Data::default(),
        sent,
        1,
    )
    .await;
    answers.remove(0)
}

/// The first frames of the answer to a client that is the user `a`.
async fn answers(
    handler: &GraphQLSubscription,
    data: Data,
    sent: Vec<u8>,
    count: usize,
) -> Vec<(u8, String)> {
    answers_within(64 * 1024, handler, data, sent, count).await
}

/// A request for a connection.
fn upgrade() -> TestRequest {
    TestRequest::get()
        .insert_header(("upgrade", "websocket"))
        .insert_header(("connection", "upgrade"))
        .insert_header(("sec-websocket-version", "13"))
        .insert_header(("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="))
        .insert_header(("sec-websocket-protocol", "graphql-transport-ws"))
}

/// The same from a server with another limit.
async fn answers_within(
    max_json_size: usize,
    handler: &GraphQLSubscription,
    data: Data,
    sent: Vec<u8>,
    count: usize,
) -> Vec<(u8, String)> {
    let options = RequestOptions::default().max_json_size(max_json_size);
    let mut server = connect(options, handler, data, sent).await;
    let mut answers = Vec::new();
    while answers.len() < count {
        let answer = server.next().await.expect("no answer");
        // The one that asks whether the client is there is not an answer.
        if answer.0 != PING {
            answers.push(answer);
        }
    }
    answers
}

/// What a server sends to a client.
struct Server {
    body: Pin<Box<dyn MessageBody<Error = Box<dyn std::error::Error>>>>,
    /// What came and is not read yet, from the place on.
    rest: Vec<u8>,
    at: usize,
}

impl Server {
    /// The kind of the next frame, which is a short one, and its text. `None` at the end of
    /// the connection.
    async fn next(&mut self) -> Option<(u8, String)> {
        loop {
            if let [kind, length, rest @ ..] = &self.rest[self.at..]
                && let Some(payload) = rest.get(..usize::from(*length))
            {
                assert!(*length < 126);
                self.at += 2 + payload.len();
                return Some((kind & 15, String::from_utf8_lossy(payload).into_owned()));
            }
            // What comes at once can be more than one frame.
            let sent = poll_fn(|cx| self.body.as_mut().poll_next(cx)).await?;
            self.rest.drain(..self.at);
            self.at = 0;
            self.rest.extend_from_slice(&sent.unwrap());
        }
    }
}

/// Opens a connection for a client that is the user `a`, and sends all of this at once.
async fn connect(
    options: RequestOptions,
    handler: &GraphQLSubscription,
    data: Data,
    sent: Vec<u8>,
) -> Server {
    let sent = stream::iter([Ok(Bytes::from(sent))]).chain(stream::pending());
    let (request, _): (HttpRequest, _) = upgrade()
        .insert_header(("x-user", "a"))
        .app_data(options)
        .to_http_parts();
    let mut payload = dev::Payload::from(Box::pin(sent) as Pin<Box<dyn Stream<Item = _>>>);
    let payload = Payload::from_request(&request, &mut payload).await.unwrap();
    let response = handler.start_with_data(&request, payload, data).unwrap();
    Server {
        body: Box::pin(response.into_body()),
        rest: Vec::new(),
        at: 0,
    }
}

fn in_parts(count: usize) -> Vec<u8> {
    let part = [b' '; 1024];
    let mut sent = frame(TEXT, &part);
    for _ in 1..count {
        sent.extend(frame(CONTINUATION, &part));
    }
    sent.extend(frame(LAST | CONTINUATION, br#"{"type":"connection_init"}"#));
    sent
}

#[actix_rt::test]
async fn a_message_in_parts_has_a_limit() {
    let ack = r#"{"type":"connection_ack"}"#.to_string();
    assert_eq!(answer(in_parts(60)).await, (TEXT, ack));
    let (kind, reason) = answer(in_parts(64)).await;
    assert_eq!(kind, CLOSE, "{reason:?}");
    assert!(reason.ends_with("The message is too large"), "{reason:?}");
}

#[actix_rt::test]
async fn a_message_in_one_frame_has_the_same_limit() {
    let handler = GraphQLSubscription::new(schema());
    let init = format!("{:<100}", r#"{"type":"connection_init"}"#);
    for kind in [TEXT, BINARY] {
        let ask = |max| {
            let sent = frame(LAST | kind, init.as_bytes());
            answers_within(max, &handler, Data::default(), sent, 1)
        };
        let ack = r#"{"type":"connection_ack"}"#.to_string();
        assert_eq!(ask(100).await, [(TEXT, ack)]);
        let (kind, reason) = ask(99).await.remove(0);
        assert_eq!(kind, CLOSE, "{reason:?}");
        assert!(reason.ends_with("The message is too large"), "{reason:?}");
    }
}

/// Counts its subscriptions, which say nothing.
struct Silent(Arc<AtomicUsize>);

#[Subscription]
impl Silent {
    async fn silent(&self) -> impl Stream<Item = i32> + use<> {
        self.0.fetch_add(1, Ordering::Relaxed);
        stream::pending()
    }
}

/// A client may send all that it wants at once. Nothing waits then for the ping of the
/// server, which is the only thing that happens later.
#[actix_rt::test]
async fn many_messages_at_once_are_read_without_a_pause() {
    const OPERATIONS: usize = 1_000;
    // Time only passes here when nothing else is left to do.
    tokio::time::pause();
    let started = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, Silent(started.clone())).unwrap();
    let handler = GraphQLSubscription::new(schema);
    let ask = |id: usize, query: &str| {
        let ask = format!(r#"{{"type":"subscribe","id":"{id}","payload":{{"query":"{query}"}}}}"#);
        frame(LAST | TEXT, ask.as_bytes())
    };
    let mut sent = frame(LAST | TEXT, br#"{"type":"connection_init"}"#);
    for id in 1..OPERATIONS {
        sent.extend(ask(id, "subscription { silent }"));
    }
    sent.extend(ask(OPERATIONS, "{ value }"));
    let answers = [
        r#"{"type":"connection_ack"}"#,
        r#"{"type":"next","id":"1000","payload":{"data":{"value":1}}}"#,
        r#"{"type":"complete","id":"1000"}"#,
    ];
    // What is done first is up to chance, so one connection says little.
    for connection in 1..=40 {
        let options = RequestOptions::default();
        let mut server = connect(options, &handler, Data::default(), sent.clone()).await;
        started.store(0, Ordering::Relaxed);
        for answer in answers {
            let (kind, text) = server.next().await.unwrap();
            let started = started.load(Ordering::Relaxed);
            assert_eq!(
                (kind, &*text),
                (TEXT, answer),
                "connection {connection} paused after {started} operations"
            );
        }
        assert_eq!(started.load(Ordering::Relaxed), OPERATIONS - 1);
    }
}

/// The limit is that of the options, and not one that each frame has of its own.
#[actix_rt::test]
async fn a_long_message_can_be_one_frame() {
    const MIB: usize = 1024 * 1024;
    let handler = GraphQLSubscription::new(schema());
    let max = RequestOptions::default().max_json_size;
    let half = max / 2;
    let init = |length: usize| {
        let mut init = br#"{"type":"connection_init"}"#.to_vec();
        init.resize(length, b' ');
        init
    };
    let in_two = |length: usize| {
        let init = init(length);
        let (first, last) = init.split_at(half);
        [frame(TEXT, first), frame(LAST | CONTINUATION, last)].concat()
    };
    let in_one = |length: usize| frame(LAST | TEXT, &init(length));
    for (sent, is_taken) in [
        (in_one(MIB - 1), true),
        (in_one(MIB + 1), true),
        (in_one(max), true),
        (in_one(max + 1), false),
        (in_two(max), true),
        (in_two(max + 1), false),
    ] {
        let length = sent.len();
        let options = RequestOptions::default();
        let mut server = connect(options, &handler, Data::default(), sent).await;
        let first = server.next().await;
        if is_taken {
            let ack = r#"{"type":"connection_ack"}"#.to_string();
            assert_eq!(first, Some((TEXT, ack)), "{length}");
            continue;
        }
        let (kind, reason) = first.expect("closed without a reason");
        assert_eq!(kind, CLOSE, "{length}");
        assert_eq!(reason, "\u{3}\u{fffd}The message is too large");
        assert_eq!(server.next().await, None, "the connection goes on");
    }
}

/// A page of another site cannot open a connection with the cookies of a user.
#[actix_rt::test]
async fn a_page_of_another_host_is_refused() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let handler = GraphQLSubscription::new(schema()).request_data(move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let app = test::init_service(App::new().route("/", web::get().to(handler))).await;
    for (origin, status) in [
        (None, 101),
        (Some("https://api.example"), 101),
        (Some("https://other.example"), 403),
        (Some("null"), 403),
    ] {
        let before = asked.load(Ordering::Relaxed);
        let mut request = upgrade()
            .insert_header(("host", "api.example"))
            .insert_header(("cookie", "session=1"))
            .insert_header(("x-forwarded-host", "other.example"));
        if let Some(origin) = origin {
            request = request.insert_header(("origin", origin));
        }
        let response = test::call_service(&app, request.to_request()).await;
        assert_eq!(response.status(), status, "{origin:?}");
        let calls = asked.load(Ordering::Relaxed) - before;
        assert_eq!(calls, usize::from(status == 101), "{origin:?}");
    }
}

#[actix_rt::test]
async fn a_handler_says_which_pages_it_accepts() {
    let listed = OriginPolicy::listed(["https://app.example"]).unwrap();
    for (policy, origin, status) in [
        (listed.clone(), "https://app.example", 101),
        (listed.clone(), "https://api.example", 403),
        (listed, "null", 403),
        (OriginPolicy::any(), "https://other.example", 101),
        (OriginPolicy::any(), "null", 101),
    ] {
        let handler = GraphQLSubscription::new(schema()).origin_policy(policy);
        let app = test::init_service(App::new().route("/", web::get().to(handler))).await;
        let request = upgrade()
            .insert_header(("host", "api.example"))
            .insert_header(("origin", origin));
        let response = test::call_service(&app, request.to_request()).await;
        assert_eq!(response.status(), status, "{origin}");
    }
}

/// One handler has the callbacks for all of its connections.
#[actix_rt::test]
async fn each_connection_has_data_of_the_http_request() {
    let handler = GraphQLSubscription::new(schema())
        .request_data(|request, data| {
            let user = request.headers().get("x-user");
            data.insert(User(user.unwrap().to_str().unwrap().to_owned()));
        })
        .on_connection_init(|payload| async move {
            let mut data = Data::default();
            if let Value::String(session) = payload {
                data.insert(Session(session.to_string()));
            }
            Ok(data)
        })
        .on_ping(|_, payload| async move { Ok(payload) });
    let ask = br#"{"type":"subscribe","id":"1","payload":{"query":"{ users }"}}"#;
    for (session, init, users) in [
        (
            "b",
            r#"{"type":"connection_init","payload":"c"}"#,
            r#""a","c""#,
        ),
        ("b", r#"{"type":"connection_init"}"#, r#""a","b""#),
    ] {
        let sent = [
            frame(LAST | TEXT, init.as_bytes()),
            frame(LAST | TEXT, br#"{"type":"ping","payload":1}"#),
            frame(LAST | TEXT, ask),
        ];
        let mut data = Data::default();
        data.insert(Session(session.to_string()));
        let answers = answers(&handler, data, sent.concat(), 3).await;
        assert_eq!(answers[0].1, r#"{"type":"connection_ack"}"#);
        let next =
            format!(r#"{{"type":"next","id":"1","payload":{{"data":{{"users":[{users}]}}}}}}"#);
        let pong = r#"{"type":"pong","payload":1}"#;
        let mut texts = [&*answers[1].1, &*answers[2].1];
        texts.sort();
        assert_eq!(texts, [&*next, pong]);
    }
}

#[actix_rt::test]
async fn it_is_a_handler() {
    let route = web::get().to(GraphQLSubscription::new(schema()));
    let app = test::init_service(App::new().route("/", route)).await;
    let refused = test::call_service(&app, TestRequest::get().to_request()).await;
    assert_eq!(refused.status(), 400);
    let accepted = test::call_service(&app, upgrade().to_request()).await;
    assert_eq!(accepted.status(), 101);
}
