// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a client sends over a WebSocket.

#![cfg(feature = "ws")]

use std::{
    future::poll_fn,
    pin::{Pin, pin},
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
    Context, Data, EmptyMutation, EmptySubscription, Object, Schema, Value,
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
    let length = u16::try_from(payload.len()).unwrap().to_be_bytes();
    let head = [kind, 0x80 | 126, length[0], length[1], 0, 0, 0, 0];
    [&head[..], payload].concat()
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
    let sent = stream::iter([Ok(Bytes::from(sent))]).chain(stream::pending());
    let (request, _): (HttpRequest, _) = upgrade()
        .insert_header(("x-user", "a"))
        .app_data(RequestOptions::default().max_json_size(max_json_size))
        .to_http_parts();
    let mut payload = dev::Payload::from(Box::pin(sent) as Pin<Box<dyn Stream<Item = _>>>);
    let payload = Payload::from_request(&request, &mut payload).await.unwrap();
    let response = handler.start_with_data(&request, payload, data).unwrap();
    let mut body = pin!(response.into_body());
    let mut answers = Vec::new();
    let mut rest = Vec::new();
    while answers.len() < count {
        let sent = poll_fn(|cx| body.as_mut().poll_next(cx)).await;
        rest.extend_from_slice(&sent.expect("no answer").unwrap());
        // What comes at once can be more than one frame.
        while rest.len() >= 2 && rest.len() >= 2 + usize::from(rest[1]) {
            let after = rest.split_off(2 + usize::from(rest[1]));
            let text = String::from_utf8_lossy(&rest[2..]).into_owned();
            // The one that asks whether the client is there is not an answer.
            if rest[0] & 15 != PING {
                answers.push((rest[0] & 15, text));
            }
            rest = after;
        }
    }
    answers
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
