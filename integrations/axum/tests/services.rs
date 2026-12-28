// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The services with what a program gives them.

use axum::{
    body::{Body, to_bytes},
    http::{Request, request::Parts},
};
use graphql_turbo::{Context, Data, EmptyMutation, EmptySubscription, Object, Schema};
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

#[cfg(feature = "ws")]
mod websocket {
    use std::time::Duration;

    use axum::Router;
    use graphql_turbo::{Value, http::RequestOptions};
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
        let app = Router::new().route_service("/ws", service);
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
            let kind = client.read_u8().await.unwrap();
            let length = usize::from(client.read_u8().await.unwrap());
            assert!(length < 126, "{length}");
            let mut payload = vec![0; length];
            client.read_exact(&mut payload).await.unwrap();
            received.push((kind, payload));
        }
        server.abort();
        received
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
        let service = service()
            .request_data(user)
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
                let first = client.read_u8().await.ok();
                assert_eq!(first == Some(TEXT), is_taken, "{first:?}");
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn a_connection_ends_with_the_timeouts_of_the_service() {
        let soon = Duration::from_millis(1);
        let silent = exchange(service().connection_init_timeout(soon), &[]).await;
        assert_eq!(silent[0].0, CLOSE);
        assert_eq!(silent[0].1[..2], 4408_u16.to_be_bytes());

        let quiet = service()
            .connection_init_timeout(None)
            .keepalive_timeout(soon);
        let quiet = exchange(quiet, &[]).await;
        assert_eq!(quiet[0].0, CLOSE);
        assert_eq!(quiet[0].1[..2], 3008_u16.to_be_bytes());
    }
}
