// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The services with what a program gives them.

use axum::{
    body::{Body, to_bytes},
    http::{Request, request::Parts},
};
use graphql_turbo::{Context, Data, EmptyMutation, EmptySubscription, LimitMode, Object, Schema};
use graphql_turbo_axum::GraphQL;
use tower_service::Service;

struct User(String);

struct Query;

#[Object]
impl Query {
    async fn user(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_opt::<User>().map(|user| user.0.clone())
    }
}

fn user(parts: &Parts, data: &mut Data) {
    if let Some(user) = parts.headers.get("x-user") {
        data.insert(User(user.to_str().unwrap().to_owned()));
    }
}

async fn send(service: &mut GraphQL, request: Request<Body>) -> String {
    let response = service.call(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn each_request_has_data_of_the_http_request() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let mut service = GraphQL::new(schema).request_data(user);
    let post = |body: &'static str| {
        Request::post("/")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    };
    let mut known = post(r#"{"query":"{ user }"}"#);
    known.headers_mut().insert("x-user", "a".parse().unwrap());
    assert_eq!(send(&mut service, known).await, r#"{"data":{"user":"a"}}"#);
    // Nothing stays for the next one.
    let unknown = post(r#"{"query":"{ user }"}"#);
    assert_eq!(
        send(&mut service, unknown).await,
        r#"{"data":{"user":null}}"#
    );
    let mut batch = post(r#"[{"query":"{ user }"},{"query":"{ user }"}]"#);
    batch.headers_mut().insert("x-user", "b".parse().unwrap());
    assert_eq!(
        send(&mut service, batch).await,
        r#"[{"data":{"user":"b"}},{"data":{"user":"b"}}]"#
    );
    let get = Request::get("/?query=%7Buser%7D")
        .header("x-graphql-turbo-preflight", "1")
        .header("x-user", "c");
    assert_eq!(
        send(&mut service, get.body(Body::empty()).unwrap()).await,
        r#"{"data":{"user":"c"}}"#
    );
}

/// Whether the caller sent a header that this server trusts.
fn limits(parts: &Parts, data: &mut Data) {
    if parts.headers.contains_key("x-trusted") {
        data.insert(LimitMode::SafeMax);
    }
}

#[tokio::test]
async fn a_request_with_the_mark_in_its_data_has_the_safe_maximum() {
    const HELD: &str = r#""extensions":{"code":"ALIAS_LIMIT_EXCEEDED","actual":2,"limit":1}"#;
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_aliases(1)
        .finish()
        .unwrap();
    let mut service = GraphQL::new(schema).request_data(limits);
    let one = r#"{"query":"{ a: user b: user }"}"#;
    let answer = r#"{"data":{"a":null,"b":null}}"#;
    for (body, answer, refused) in [
        (one.to_owned(), answer.to_owned(), 1),
        (format!("[{one},{one}]"), format!("[{answer},{answer}]"), 2),
    ] {
        let post = || {
            Request::post("/")
                .header("content-type", "application/json")
                .body(Body::from(body.clone()))
                .unwrap()
        };
        let mut trusted = post();
        let mark = "1".parse().unwrap();
        trusted.headers_mut().insert("x-trusted", mark);
        assert_eq!(send(&mut service, trusted).await, answer);
        // Neither is the one after it.
        let held = send(&mut service, post()).await;
        assert_eq!(held.matches(HELD).count(), refused, "{held}");
    }
}

#[cfg(feature = "ws")]
mod websocket {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use axum::{Router, extract::State, routing::get};
    use graphql_turbo::{
        Value,
        http::{OriginPolicy, RequestOptions, WebSocketHandle, WebSocketOptions},
    };
    use graphql_turbo_axum::{GraphQLOptions, GraphQLSubscription};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        task::JoinHandle,
    };

    use super::*;

    struct Role(String);

    struct Asked;

    #[Object]
    impl Asked {
        async fn who(&self, ctx: &Context<'_>) -> String {
            let user = &ctx.data_unchecked::<User>().0;
            let role = &ctx.data_unchecked::<Role>().0;
            format!("{user} {role}")
        }
    }

    const TEXT: u8 = 0x81;
    const BINARY: u8 = 0x82;
    const CLOSE: u8 = 0x88;

    /// Sends messages to a server that has the service, and has one answer to each.
    /// Without messages it waits for the first one of the server.
    async fn exchange(service: GraphQLSubscription, sent: &[&str]) -> Vec<(u8, Vec<u8>)> {
        exchange_with(Router::new().route_service("/ws", service), sent).await
    }

    async fn exchange_with(app: Router, sent: &[&str]) -> Vec<(u8, Vec<u8>)> {
        let (mut client, server, answer) = open(app, &["x-user: a"]).await;
        assert!(answer.starts_with("HTTP/1.1 101"), "{answer:?}");

        let mut received = Vec::new();
        for index in 0..sent.len().max(1) {
            if let Some(message) = sent.get(index) {
                // The mask is of zeros, which changes nothing.
                let length = 0x80 | u8::try_from(message.len()).unwrap();
                let frame = [&[TEXT, length, 0, 0, 0, 0], message.as_bytes()].concat();
                client.write_all(&frame).await.unwrap();
            }
            received.push(receive(&mut client).await);
        }
        server.abort();
        received
    }

    /// The next frame of the server.
    async fn receive(client: &mut TcpStream) -> (u8, Vec<u8>) {
        let kind = client.read_u8().await.unwrap();
        let length = match client.read_u8().await.unwrap() {
            126 => usize::from(client.read_u16().await.unwrap()),
            length => usize::from(length),
        };
        assert!(length < 1_000, "{length}");
        let mut payload = vec![0; length];
        client.read_exact(&mut payload).await.unwrap();
        (kind, payload)
    }

    /// Asks a server for a connection. It gives the head of the answer as well.
    async fn open(app: Router, headers: &[&str]) -> (TcpStream, JoinHandle<()>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let head = [
            "GET /ws HTTP/1.1",
            "host: localhost",
            "connection: upgrade",
            "upgrade: websocket",
            "sec-websocket-version: 13",
            "sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==",
            "sec-websocket-protocol: graphql-transport-ws",
        ];
        let head = [&head[..], headers, &["\r\n"]].concat().join("\r\n");
        client.write_all(head.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            answer.push(client.read_u8().await.unwrap());
        }
        (client, server, String::from_utf8(answer).unwrap())
    }

    fn service() -> GraphQLSubscription {
        GraphQLSubscription::new(Schema::new(Asked, EmptyMutation, EmptySubscription).unwrap())
    }

    #[tokio::test]
    async fn a_connection_has_data_of_the_http_request_and_of_the_callback() {
        let options = WebSocketOptions::default()
            .on_connection_init(|payload| async move {
                let mut data = Data::default();
                data.insert(Role(payload.to_string()));
                Ok(data)
            })
            .on_ping(|data, payload| {
                let user = data.and_then(|data| data.get(&std::any::TypeId::of::<User>()));
                let is_known = user.is_some();
                async move {
                    assert_eq!(payload, None);
                    Ok(Some(Value::from(is_known)))
                }
            });
        let service = service().request_data(user).options(options);
        let received = exchange(
            service,
            &[
                r#"{"type":"connection_init","payload":7}"#,
                r#"{"type":"ping"}"#,
                r#"{"type":"subscribe","id":"1","payload":{"query":"{ who }"}}"#,
            ],
        )
        .await;
        let received: Vec<_> = received
            .into_iter()
            .map(|(kind, text)| (kind, String::from_utf8(text).unwrap()))
            .collect();
        let text = |text: &str| (TEXT, text.to_owned());
        assert_eq!(
            received,
            [
                text(r#"{"type":"connection_ack"}"#),
                text(r#"{"type":"pong","payload":true}"#),
                text(r#"{"type":"next","id":"1","payload":{"data":{"who":"a 7"}}}"#),
            ]
        );
    }

    /// The client gets the code before the socket is closed.
    #[tokio::test]
    async fn a_connection_can_be_ended_from_outside() {
        let handle = WebSocketHandle::default();
        let of_connection = handle.clone();
        let service = service().request_data(move |_, data| data.insert(of_connection.clone()));
        let app = Router::new().route_service("/ws", service);
        let (mut client, server, _) = open(app, &[]).await;
        let init = br#"{"type":"connection_init"}"#;
        let length = 0x80 | u8::try_from(init.len()).unwrap();
        let frame = [&[TEXT, length, 0, 0, 0, 0], &init[..]].concat();
        client.write_all(&frame).await.unwrap();
        let ack = br#"{"type":"connection_ack"}"#.to_vec();
        assert_eq!(receive(&mut client).await, (TEXT, ack));
        handle.close();
        let (kind, payload) = receive(&mut client).await;
        assert_eq!(kind, CLOSE);
        let (code, reason) = payload.split_at(2);
        assert_eq!(code, 4403_u16.to_be_bytes());
        assert_eq!(reason, b"The server has closed the connection");
        server.abort();
    }

    /// The data of the handler and that of the service are both there.
    #[tokio::test]
    async fn a_handler_starts_a_connection_with_its_data() {
        let handler = |State(service): State<GraphQLSubscription>, parts: Parts| async move {
            let mut data = Data::default();
            data.insert(Role("7".to_owned()));
            service.start_with_data(parts, data).await
        };
        let app = Router::new()
            .route("/ws", get(handler))
            .with_state(service().request_data(user));
        let sent = [
            r#"{"type":"connection_init"}"#,
            r#"{"type":"subscribe","id":"1","payload":{"query":"{ who }"}}"#,
        ];
        let received = exchange_with(app, &sent).await;
        let expected = r#"{"type":"next","id":"1","payload":{"data":{"who":"a 7"}}}"#;
        assert_eq!(received[1], (TEXT, expected.as_bytes().to_vec()));
    }

    /// The data of a connection marks all of its operations, and no other connection's.
    #[tokio::test]
    async fn a_connection_with_the_mark_in_its_data_has_the_safe_maximum() {
        let service = || {
            let schema = Schema::build(super::Query, EmptyMutation, EmptySubscription)
                .limit_aliases(1)
                .finish()
                .unwrap();
            let options = WebSocketOptions::default().on_connection_init(|payload| async move {
                let mut data = Data::default();
                if payload == Value::from(true) {
                    data.insert(LimitMode::SafeMax);
                }
                Ok(data)
            });
            GraphQLSubscription::new(schema).options(options)
        };
        let answer = r#"{"type":"next","id":"1","payload":{"data":{"a":null,"b":null}}}"#;
        let held = r#""extensions":{"code":"ALIAS_LIMIT_EXCEEDED","actual":2,"limit":1}"#;
        for (payload, expected) in [("true", answer), ("false", held)] {
            let init = format!(r#"{{"type":"connection_init","payload":{payload}}}"#);
            let query = r#"{"query":"{ a: user b: user }"}"#;
            let subscribe = format!(r#"{{"type":"subscribe","id":"1","payload":{query}}}"#);
            let received = exchange(service(), &[&init, &subscribe]).await;
            let received = String::from_utf8(received[1].1.clone()).unwrap();
            assert!(received.contains(expected), "{received}");
        }
    }

    /// A message in one frame has the limit of the options, as text and as bytes.
    #[tokio::test]
    async fn a_message_has_a_limit() {
        let init = format!("{:<100}", r#"{"type":"connection_init"}"#);
        for kind in [TEXT, BINARY] {
            for (max, is_taken) in [(100, true), (99, false)] {
                let app = Router::new()
                    .route_service("/ws", service())
                    .layer(GraphQLOptions(RequestOptions::default().max_json_size(max)));
                let (mut client, server, _) = open(app, &[]).await;
                let frame = [&[kind, 0x80 | 100, 0, 0, 0, 0], init.as_bytes()].concat();
                client.write_all(&frame).await.unwrap();
                let first = client.read_u8().await.unwrap();
                assert_eq!(first, if is_taken { TEXT } else { CLOSE });
                server.abort();
            }
        }
    }

    /// A page of another site cannot open a connection with the cookies of a user.
    #[tokio::test]
    async fn a_page_of_another_host_is_refused() {
        for (origin, status) in [
            (None, 101),
            (Some("origin: http://localhost"), 101),
            (Some("origin: https://other.example"), 403),
            (Some("origin: null"), 403),
        ] {
            let asked = Arc::new(AtomicUsize::new(0));
            let count = asked.clone();
            let service = service().request_data(move |_, _| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            let app = Router::new().route_service("/ws", service);
            let mut headers = vec!["cookie: session=1", "x-forwarded-host: other.example"];
            headers.extend(origin);
            let (_client, server, answer) = open(app, &headers).await;
            let expected = format!("HTTP/1.1 {status} ");
            assert!(answer.starts_with(&expected), "{origin:?} {answer}");
            let calls = asked.load(Ordering::Relaxed);
            assert_eq!(calls, usize::from(status == 101), "{origin:?}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn a_service_says_which_pages_it_accepts() {
        let listed = OriginPolicy::listed(["https://app.example"]).unwrap();
        for (policy, origin, status) in [
            (listed.clone(), "origin: https://app.example", 101),
            (listed.clone(), "origin: http://localhost", 403),
            (listed, "origin: null", 403),
            (OriginPolicy::any(), "origin: https://other.example", 101),
            (OriginPolicy::any(), "origin: null", 101),
        ] {
            let app = Router::new().route_service(
                "/ws",
                service().options(WebSocketOptions::default().origin_policy(policy)),
            );
            let (_client, server, answer) = open(app, &[origin]).await;
            let expected = format!("HTTP/1.1 {status} ");
            assert!(answer.starts_with(&expected), "{origin} {answer}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn a_connection_ends_with_the_timeouts_of_the_service() {
        let soon = Duration::from_millis(1);
        let options = WebSocketOptions::default();
        let silent = service().options(options.clone().connection_init_timeout(soon));
        let silent = exchange(silent, &[]).await;
        assert_eq!(silent[0].0, CLOSE);
        assert_eq!(silent[0].1[..2], 4408_u16.to_be_bytes());

        let options = options.connection_init_timeout(None);
        let quiet = service().options(options.keepalive_interval(soon));
        let app = Router::new().route_service("/ws", quiet);
        let (mut client, server, _) = open(app, &[]).await;
        let ping = (TEXT, br#"{"type":"ping"}"#.to_vec());
        assert_eq!(receive(&mut client).await, ping);
        let (kind, reason) = receive(&mut client).await;
        assert_eq!(kind, CLOSE);
        assert_eq!(reason[..2], 3008_u16.to_be_bytes());
        server.abort();
    }
}
