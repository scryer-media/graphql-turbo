// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![cfg(feature = "tokio")]

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_channel::mpsc;
use futures_util::{
    SinkExt,
    stream::{BoxStream, Stream, StreamExt},
};
use graphql_turbo::{
    http::{WebSocketProtocols, WsCloseCode, WsMessage},
    runtime::Runtime,
    *,
};

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

#[tokio::test]
pub async fn test_subscription_ws_transport() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "subscription { values }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    for i in 0..10 {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &stream.next().await.unwrap().into_text().unwrap()
            )
            .unwrap(),
            serde_json::json!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "values": i } },
            }),
        );
    }

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "complete",
            "id": "1",
        }),
    );
}

#[tokio::test]
pub async fn test_subscription_ws_transport_with_token() {
    struct Token(String);

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self, ctx: &Context<'_>) -> Result<impl Stream<Item = i32>> {
            if ctx.data_unchecked::<Token>().0 != "123456" {
                return Err("forbidden".into());
            }
            Ok(futures_util::stream::iter(0..10))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema.clone(), rx, WebSocketProtocols::GraphqlTransportWs)
        .options(
            &http::WebSocketOptions::default().on_connection_init(|value| async {
                #[derive(serde::Deserialize)]
                struct Payload {
                    token: String,
                }

                let payload: Payload = from_value(value).unwrap();
                let mut data = Data::default();
                data.insert(Token(payload.token));
                Ok(data)
            }),
        );

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
            "payload": { "token": "123456" }
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
            "type": "connection_ack",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "subscription { values }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    for i in 0..10 {
        assert_eq!(
            Some(value!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "values": i } },
            })),
            serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
        );
    }

    assert_eq!(
        Some(value!({
            "type": "complete",
            "id": "1",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    let (mut tx, rx) = mpsc::unbounded();
    let mut data = Data::default();
    data.insert(Token("123456".to_string()));
    let mut stream =
        Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs).connection_data(data);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
            "type": "connection_ack",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "subscription { values }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    for i in 0..10 {
        assert_eq!(
            Some(value!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "values": i } },
            })),
            serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
        );
    }

    assert_eq!(
        Some(value!({
            "type": "complete",
            "id": "1",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );
}

/// What the client says who it is takes the place of what its headers say.
#[tokio::test]
async fn what_the_client_says_is_who_it_is() {
    struct Query;

    #[Object]
    impl Query {
        async fn seen(&self, ctx: &Context<'_>) -> [u16; 2] {
            [
                u16::from(*ctx.data_unchecked::<u8>()),
                *ctx.data_unchecked(),
            ]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let mut data = Data::default();
    data.insert(1_u8);
    data.insert(1_u16);
    let (tx, rx) = mpsc::unbounded();
    let mut socket = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs)
        .connection_data(data)
        .options(
            &http::WebSocketOptions::default().on_connection_init(|_| async {
                let mut data = Data::default();
                data.insert(2_u8);
                Ok(data)
            }),
        );
    for message in [
        r#"{"type":"connection_init"}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{ seen }"}}"#,
    ] {
        tx.unbounded_send(message.to_string()).unwrap();
    }
    assert!(socket.next().await.is_some());
    let answer = socket.next().await.unwrap().into_text().unwrap();
    assert!(answer.contains("[2,1]"), "{answer}");
}

#[tokio::test]
pub async fn test_subscription_ws_transport_error() {
    struct Event {
        value: i32,
    }

    #[Object]
    impl Event {
        async fn value(&self) -> Result<i32> {
            if self.value < 5 {
                Ok(self.value)
            } else {
                Err("TestError".into())
            }
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self) -> impl Stream<Item = Event> {
            futures_util::stream::iter((0..10).map(|n| Event { value: n }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init"
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
            "type": "connection_ack",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "subscription { events { value } }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    for i in 0i32..5 {
        assert_eq!(
            Some(value!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "events": { "value": i } } },
            })),
            serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
        );
    }

    assert_eq!(
        Some(value!({
            "type": "next",
            "id": "1",
            "payload": {
                "data": null,
                "errors": [{
                    "message": "TestError",
                    "locations": [{"line": 1, "column": 25}],
                    "path": ["events", "value"],
                }],
            },
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );
}

#[tokio::test]
pub async fn test_subscription_init_error() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self) -> impl Stream<Item = i32> {
            futures_util::stream::once(async move { 10 })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs).options(
        &http::WebSocketOptions::default()
            .on_connection_init(|_| async move { Err("Error!".into()) }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init"
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        (WsCloseCode::Forbidden, "Error!".to_string()),
        dbg!(stream.next().await.unwrap()).into_close().unwrap()
    );
}

#[tokio::test]
pub async fn test_subscription_too_many_initialisation_requests_error() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self) -> impl Stream<Item = i32> {
            futures_util::stream::once(async move { 10 })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init"
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
            "type": "connection_ack",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init"
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        (
            WsCloseCode::TooManyInits,
            "Too many initialisation requests".to_string()
        ),
        stream.next().await.unwrap().into_close().unwrap()
    );
}

#[tokio::test]
pub async fn test_query_over_websocket() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            999
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
        "type": "connection_ack",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "query { value }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        Some(value!({
            "type": "next",
            "id": "1",
            "payload": { "data": { "value": 999 } },
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );

    assert_eq!(
        Some(value!({
            "type": "complete",
            "id": "1",
        })),
        serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
    );
}

/// The messages of a query are its one answer, whatever it leaves for later elsewhere.
#[cfg(feature = "incremental-delivery")]
#[tokio::test]
pub async fn test_query_with_defer_over_websocket() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            999
        }
        async fn other(&self) -> Vec<i32> {
            vec![1, 2]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ value ... @defer { other @stream } }";
    for (protocol, start, next) in [
        (WebSocketProtocols::GraphQLWS, "subscribe", "next"),
        (
            WebSocketProtocols::SubscriptionsTransportWS,
            "start",
            "data",
        ),
    ] {
        let (mut tx, rx) = mpsc::unbounded();
        let mut stream = http::WebSocket::new(schema.clone(), rx, protocol);
        tx.send(r#"{"type":"connection_init"}"#.to_owned())
            .await
            .unwrap();
        stream.next().await.unwrap();
        let payload = value!({ "query": query });
        let message = value!({ "type": start, "id": "1", "payload": payload });
        tx.send(serde_json::to_string(&message).unwrap())
            .await
            .unwrap();
        for expected in [
            value!({
                "type": next,
                "id": "1",
                "payload": { "data": { "value": 999, "other": [1, 2] } },
            }),
            value!({ "type": "complete", "id": "1" }),
        ] {
            let text = stream.next().await.unwrap().into_text().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
        }
    }
}

#[tokio::test]
pub async fn test_start_before_connection_init() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            999
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "query { value }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        stream.next().await.unwrap().into_close().unwrap(),
        (WsCloseCode::Unauthorized, "Unauthorized".to_string())
    );
}

#[tokio::test]
pub async fn test_stream_drop() {
    type Dropped = Arc<Mutex<bool>>;

    struct TestStream {
        inner: BoxStream<'static, i32>,
        dropped: Dropped,
    }

    impl Drop for TestStream {
        fn drop(&mut self) {
            *self.dropped.lock().unwrap() = true;
        }
    }

    impl Stream for TestStream {
        type Item = i32;
        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.inner.as_mut().poll_next(cx)
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            999
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> {
            TestStream {
                inner: Box::pin(futures_util::stream::repeat(10).then(|value| async move {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    value
                })),
                dropped: ctx.data_unchecked::<Dropped>().clone(),
            }
        }
    }

    let dropped = Dropped::default();
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .data(dropped.clone())
        .finish()
        .unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "subscribe",
            "id": "1",
            "payload": {
                "query": "subscription { values }"
            },
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    for _ in 0..5 {
        assert_eq!(
            Some(value!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "values": 10 } },
            })),
            serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap()
        );
    }

    tx.send(
        serde_json::to_string(&value!({
            "type": "complete",
            "id": "1",
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    tx.send(r#"{"type":"ping"}"#.to_string()).await.unwrap();

    // The client knows that it completed the operation, so nothing says so.
    loop {
        let value =
            serde_json::from_str(&stream.next().await.unwrap().into_text().unwrap()).unwrap();
        if value
            == Some(value!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "values": 10 } },
            }))
        {
            continue;
        } else {
            assert_eq!(Some(value!({ "type": "pong" })), value);
            break;
        }
    }

    assert!(*dropped.lock().unwrap());
}

#[tokio::test]
pub async fn test_ping_pong() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    for _ in 0..5 {
        tx.send(
            serde_json::to_string(&value!({
                "type": "ping",
            }))
            .unwrap(),
        )
        .await
        .unwrap();

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &stream.next().await.unwrap().into_text().unwrap()
            )
            .unwrap(),
            serde_json::json!({
                "type": "pong",
            }),
        );
    }

    tx.send(
        serde_json::to_string(&value!({
            "type": "pong",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert!(
        tokio::time::timeout(Duration::from_millis(100), stream.next())
            .await
            .is_err()
    );
}

#[tokio::test]
pub async fn test_connection_terminate() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_terminate",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    // Only the older protocol has this message.
    assert_eq!(
        stream.next().await.unwrap().into_close().unwrap().0.code(),
        4400
    );
    assert!(stream.next().await.is_none());
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
pub async fn a_client_that_does_not_answer_a_ping_is_closed() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs)
        .options(&http::WebSocketOptions::default().keepalive_interval(Duration::from_secs(3)))
        .start_timers(&Runtime::tokio());

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .is_err()
    );

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), stream.next()).await,
        Ok(text(r#"{"type":"ping"}"#))
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(4), stream.next()).await,
        Ok(Some(WsMessage::Close(
            WsCloseCode::Timeout,
            "timeout".to_string()
        )))
    );

    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
pub async fn each_message_of_the_client_counts_as_an_answer() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs)
        .options(&http::WebSocketOptions::default().keepalive_interval(Duration::from_secs(3)))
        .start_timers(&Runtime::tokio());

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    tokio::time::sleep(Duration::from_secs(2)).await;

    tx.send(
        serde_json::to_string(&value!({
            "type": "ping",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "pong",
        }),
    );

    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .is_err()
    );

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), stream.next()).await,
        Ok(text(r#"{"type":"ping"}"#))
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(4), stream.next()).await,
        Ok(Some(WsMessage::Close(
            WsCloseCode::Timeout,
            "timeout".to_string()
        )))
    );

    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_on_ping() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter(0..10)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (mut tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs).options(
        &http::WebSocketOptions::default().on_ping(|_, payload| async move {
            assert_eq!(payload, Some(value!({"a": 1, "b": "abc"})));
            Ok(Some(value!({ "a": "abc", "b": 1 })))
        }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "connection_init",
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "connection_ack",
        }),
    );

    tx.send(
        serde_json::to_string(&value!({
            "type": "ping",
            "payload": {
                "a": 1,
                "b": "abc"
            }
        }))
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(
            &stream.next().await.unwrap().into_text().unwrap()
        )
        .unwrap(),
        serde_json::json!({
            "type": "pong",
            "payload": {
                "a": "abc",
                "b": 1
            }
        }),
    );
}

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        10
    }

    async fn fails(&self) -> Result<i32> {
        Err("failed".into())
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn never(&self) -> impl Stream<Item = i32> {
        futures_util::stream::pending()
    }

    async fn refused(&self) -> Result<impl Stream<Item = i32>> {
        Err::<futures_util::stream::Empty<i32>, _>("refused".into())
    }
}

fn connect(protocol: WebSocketProtocols) -> (mpsc::UnboundedSender<String>, Socket) {
    let (tx, rx) = mpsc::unbounded();
    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    (tx, Socket::new(schema, rx, protocol))
}

fn text(message: &str) -> Option<WsMessage> {
    Some(WsMessage::Text(message.to_string()))
}

const INIT: &str = r#"{"type":"connection_init"}"#;
const ACK: &str = r#"{"type":"connection_ack"}"#;

fn subscribe(id: &str, query: &str) -> String {
    format!(r#"{{"type":"subscribe","id":"{id}","payload":{{"query":"{query}"}}}}"#)
}

#[tokio::test]
async fn test_close_codes() {
    let never = subscribe("1", "subscription { never }");
    for (messages, code) in [
        (vec!["{}"], 4400),
        (vec!["hunter2"], 4400),
        (vec![r#"{"type":"hunter2"}"#], 4400),
        (vec![r#"{"type":"subscribe","id":"1"}"#], 4400),
        (vec![INIT, r#"{"type":"stop","id":"1"}"#], 4400),
        (
            vec![INIT, r#"{"type":"subscribe","id":"1","payload":{}}"#],
            4400,
        ),
        (
            vec![
                INIT,
                r#"{"type":"start","id":"1","payload":{"query":"{ value }"}}"#,
            ],
            4400,
        ),
        (vec![&never], 4401),
        (vec![INIT, &never, &never], 4409),
        (vec![INIT, INIT], 4429),
    ] {
        let (tx, mut socket) = connect(WebSocketProtocols::GraphqlTransportWs);
        for message in &messages {
            tx.unbounded_send(message.to_string()).unwrap();
        }
        let mut closed = socket.next().await;
        if messages[0] == INIT {
            assert_eq!(closed, text(ACK));
            closed = socket.next().await;
        }
        let (closed, reason) = closed.unwrap().into_close().unwrap();
        assert_eq!(closed.code(), code, "{messages:?}");
        assert!(!reason.contains("hunter2"), "{reason}");
        assert_eq!(socket.next().await, None);
    }
}

#[tokio::test]
async fn test_messages_while_the_connection_is_not_accepted_yet() {
    for (message, code) in [
        (subscribe("1", "{ value }"), 4401),
        (INIT.to_string(), 4429),
    ] {
        let (tx, socket) = connect(WebSocketProtocols::GraphqlTransportWs);
        let mut socket = socket.options(
            &http::WebSocketOptions::default()
                .on_connection_init(|_| futures_util::future::pending()),
        );
        tx.unbounded_send(INIT.to_string()).unwrap();
        tx.unbounded_send(message).unwrap();
        assert_eq!(
            socket.next().await.unwrap().into_close().unwrap().0.code(),
            code
        );
    }

    // The older protocol lets them wait.
    let (tx, socket) = connect(WebSocketProtocols::GraphqlWs);
    let (accept, accepted) = futures_channel::oneshot::channel::<()>();
    let accepted = futures_util::FutureExt::shared(accepted);
    let options = http::WebSocketOptions::default().on_connection_init(move |_| {
        let accepted = accepted.clone();
        async move {
            accepted.await.map_err(|_| "not accepted")?;
            Ok(Data::default())
        }
    });
    let mut socket = socket.options(&options);
    tx.unbounded_send(INIT.to_string()).unwrap();
    tx.unbounded_send(r#"{"type":"start","id":"1","payload":{"query":"{ value }"}}"#.to_string())
        .unwrap();
    assert!(futures_util::poll!(socket.next()).is_pending());
    accept.send(()).unwrap();
    assert_eq!(socket.next().await, text(ACK));
    assert_eq!(
        socket.next().await,
        text(r#"{"type":"data","id":"1","payload":{"data":{"value":10}}}"#)
    );
}

#[tokio::test(start_paused = true)]
async fn test_connection_init_timeout() {
    let timeout = http::DEFAULT_CONNECTION_INIT_TIMEOUT;
    for (protocol, refused) in [
        (
            WebSocketProtocols::GraphqlTransportWs,
            WsMessage::Close(WsCloseCode::InitTimeout, "Connection initialisation timeout".to_string()),
        ),
        (
            WebSocketProtocols::GraphqlWs,
            WsMessage::Text(
                r#"{"type":"connection_error","payload":{"message":"Connection initialisation timeout"}}"#
                    .to_string(),
            ),
        ),
    ] {
        let start = tokio::time::Instant::now();
        let (tx, socket) = connect(protocol);
        let mut socket = socket.options(&http::WebSocketOptions::default().connection_init_timeout(timeout)).start_timers(&Runtime::tokio());
        // Any other message changes nothing.
        tx.unbounded_send(r#"{"type":"pong"}"#.to_string()).unwrap();
        assert_eq!(socket.next().await, Some(refused));
        assert!(start.elapsed() >= timeout);
        assert_eq!(socket.next().await, None);

        // The message counts, not when it is accepted.
        let (tx, socket) = connect(protocol);
        let options = http::WebSocketOptions::default()
            .connection_init_timeout(timeout)
            .keepalive_interval(None)
            .on_connection_init(move |_| async move {
                tokio::time::sleep(timeout * 2).await;
                Ok(Data::default())
            });
        let mut socket = socket.options(&options).start_timers(&Runtime::tokio());
        tx.unbounded_send(INIT.to_string()).unwrap();
        assert_eq!(socket.next().await, text(ACK));
        assert!(
            tokio::time::timeout(timeout * 2, socket.next())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn test_an_operation_that_is_not_executed_ends_with_one_error() {
    let field = r#"{"message":"Unknown field \"other\" on type \"Query\".","locations":[{"line":1,"column":3}],"extensions":{"code":"GRAPHQL_VALIDATION_FAILED"}}"#;
    let refused =
        r#"{"message":"refused","locations":[{"line":1,"column":16}],"path":["refused"]}"#;
    for (protocol, list, next) in [
        (WebSocketProtocols::GraphqlTransportWs, true, "next"),
        (WebSocketProtocols::GraphqlWs, false, "data"),
    ] {
        let (tx, mut socket) = connect(protocol);
        tx.unbounded_send(INIT.to_string()).unwrap();
        assert_eq!(socket.next().await, text(ACK));
        for (query, error) in [("{ other }", field), ("subscription { refused }", refused)] {
            // The id can be used again, as the operation is over.
            for _ in 0..2 {
                tx.unbounded_send(match protocol {
                    WebSocketProtocols::GraphqlTransportWs => subscribe("1", query),
                    WebSocketProtocols::GraphqlWs => {
                        subscribe("1", query).replace("subscribe", "start")
                    }
                })
                .unwrap();
                let payload = if list {
                    format!("[{error}]")
                } else {
                    error.to_string()
                };
                assert_eq!(
                    socket.next().await,
                    text(&format!(
                        r#"{{"type":"error","id":"1","payload":{payload}}}"#
                    ))
                );
                assert!(futures_util::poll!(socket.next()).is_pending());
            }
        }

        // This one was executed.
        tx.unbounded_send(match protocol {
            WebSocketProtocols::GraphqlTransportWs => subscribe("2", "{ fails }"),
            WebSocketProtocols::GraphqlWs => {
                subscribe("2", "{ fails }").replace("subscribe", "start")
            }
        })
        .unwrap();
        let answer = socket.next().await.unwrap().into_text().unwrap();
        assert!(
            answer.starts_with(&format!(r#"{{"type":"{next}","id":"2""#)),
            "{answer}"
        );
        assert!(answer.ends_with(r#""data":null}}"#), "{answer}");
        assert_eq!(socket.next().await, text(r#"{"type":"complete","id":"2"}"#));
    }
}

#[tokio::test(start_paused = true)]
async fn test_keep_alive_messages_of_the_older_protocol() {
    let interval = Duration::from_secs(10);
    let start = tokio::time::Instant::now();
    let (tx, socket) = connect(WebSocketProtocols::GraphqlWs);
    let options = http::WebSocketOptions::default()
        .keepalive_interval(interval)
        .connection_init_timeout(None);
    let mut socket = socket.options(&options).start_timers(&Runtime::tokio());
    assert!(
        tokio::time::timeout(interval * 2, socket.next())
            .await
            .is_err()
    );
    tx.unbounded_send(INIT.to_string()).unwrap();
    assert_eq!(socket.next().await, text(ACK));
    for n in 0..3 {
        assert_eq!(socket.next().await, text(r#"{"type":"ka"}"#));
        // Twice in each interval, and the first one at once.
        assert_eq!(start.elapsed(), interval * 2 + interval / 2 * n);
    }
}

/// Everything that a client leaves open takes memory, so a connection has a
/// number of operations at once.
#[tokio::test]
async fn a_connection_has_so_many_operations_at_once() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn never(&self) -> impl Stream<Item = i32> {
            futures_util::stream::pending()
        }
    }

    for protocol in [
        WebSocketProtocols::GraphqlTransportWs,
        WebSocketProtocols::GraphqlWs,
    ] {
        for set in [None, Some(3)] {
            let max = set.unwrap_or(200);
            let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
            let (tx, rx) = mpsc::unbounded();
            let mut stream = Socket::new(schema, rx, protocol);
            if let Some(set) = set {
                stream = stream.options(&http::WebSocketOptions::default().max_operations(set));
            }
            let (subscribe, stop) = match protocol {
                WebSocketProtocols::GraphqlTransportWs => ("subscribe", "complete"),
                WebSocketProtocols::GraphqlWs => ("start", "stop"),
            };
            let send = |message: Value| {
                tx.unbounded_send(serde_json::to_string(&message).unwrap())
                    .unwrap();
            };
            let open = |id: String, query: &str| {
                send(value!({ "type": subscribe, "id": id, "payload": { "query": query } }));
            };
            send(value!({ "type": "connection_init" }));
            stream.next().await.unwrap();
            for id in 0..=max {
                open(id.to_string(), "subscription { never }");
            }
            send(value!({ "type": stop, "id": "0" }));
            open("again".to_string(), "{ value }");

            let mut messages = Vec::new();
            loop {
                let message = stream.next().await.unwrap().into_text().unwrap();
                let message: serde_json::Value = serde_json::from_str(&message).unwrap();
                messages.push(message);
                let last = messages.last().unwrap();
                if last["type"] == "complete" && last["id"] == "again" {
                    break;
                }
            }
            let mut errors = messages.iter().filter(|message| message["type"] == "error");
            let error = errors.next().unwrap();
            assert_eq!(errors.next(), None);
            assert_eq!(error["id"], max.to_string());
            let payload = match protocol {
                WebSocketProtocols::GraphqlTransportWs => &error["payload"][0],
                WebSocketProtocols::GraphqlWs => &error["payload"],
            };
            assert_eq!(payload["extensions"]["code"], "TOO_MANY_OPERATIONS");
            assert_eq!(payload["extensions"]["limit"], max);
            // One that ended makes room for another one.
            assert!(messages.iter().any(|message| {
                message["id"] == "again" && message["payload"]["data"]["value"] == 10
            }));
        }
    }
}

/// What a client sends stays as long as the operation it is for.
#[tokio::test]
async fn the_operations_of_a_connection_have_a_size_together() {
    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn never(&self) -> impl Stream<Item = i32> {
            futures_util::stream::pending()
        }
    }

    let connect = || {
        let schema = Schema::new(AnyQuery, EmptyMutation, Subscription).unwrap();
        let (tx, rx) = mpsc::unbounded();
        let send = move |message: Value| {
            tx.unbounded_send(serde_json::to_string(&message).unwrap())
                .unwrap();
        };
        send(value!({ "type": "connection_init" }));
        let stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);
        (send, stream)
    };
    let subscribe = |id: i32, values: usize| {
        let payload = value!({
            "query": "subscription { never }",
            // Nothing uses them, and they are there all the same.
            "variables": { "v": vec![Value::List(Vec::new()); values] },
        });
        value!({ "type": "subscribe", "id": id.to_string(), "payload": payload })
    };

    let (send, stream) = connect();
    // 8 MiB each, whatever the size of a value is with the features of this build: two
    // have room, and a third has not.
    let values = (8 << 20) / size_of::<Value>();
    let mut stream =
        stream.options(&http::WebSocketOptions::default().max_operations_size(20 << 20));
    stream.next().await.unwrap();
    for id in 0..5 {
        send(subscribe(id, values));
    }
    send(value!({ "type": "ping" }));
    let mut refused = Vec::new();
    loop {
        let message = stream.next().await.unwrap().into_text().unwrap();
        let message: serde_json::Value = serde_json::from_str(&message).unwrap();
        if message["type"] == "pong" {
            break;
        }
        assert_eq!(message["type"], "error", "{message}");
        assert_eq!(
            message["payload"][0]["extensions"],
            serde_json::json!({ "code": "OPERATIONS_TOO_LARGE", "limit": 20 << 20 })
        );
        refused.push(message["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(refused, ["2", "3", "4"]);

    // One alone may have any size that a message can have.
    let (send, stream) = connect();
    let mut stream = stream.options(&http::WebSocketOptions::default().max_operations_size(1));
    stream.next().await.unwrap();
    send(subscribe(0, 1_000));
    send(subscribe(1, 1_000));
    let message = stream.next().await.unwrap().into_text().unwrap();
    assert!(message.contains(r#""id":"1""#), "{message}");
    assert!(message.contains("OPERATIONS_TOO_LARGE"), "{message}");

    // With the safe maximum both have room, whatever is set.
    let (send, stream) = connect();
    let mut data = Data::default();
    data.insert(LimitMode::SafeMax);
    let mut stream = stream
        .options(&http::WebSocketOptions::default().max_operations_size(1))
        .connection_data(data);
    stream.next().await.unwrap();
    send(subscribe(0, 1_000));
    send(subscribe(1, 1_000));
    send(value!({ "type": "ping" }));
    let message = stream.next().await.unwrap().into_text().unwrap();
    assert!(message.contains(r#""type":"pong""#), "{message}");

    // Nor is there any end to what one message has.
    let (send, mut stream) = connect();
    stream.next().await.unwrap();
    send(subscribe(0, 1_000_000));
    let message = stream.next().await.unwrap();
    assert!(
        matches!(&message, http::WsMessage::Close(WsCloseCode::TooLarge, _)),
        "{message:?}"
    );
    assert!(stream.next().await.is_none());
}

/// Only those that run at the same time count.
#[tokio::test]
async fn a_connection_can_have_any_number_of_operations_one_after_the_other() {
    let schema = Schema::new(AnyQuery, EmptyMutation, EmptySubscription).unwrap();
    let (tx, rx) = mpsc::unbounded();
    let protocol = WebSocketProtocols::GraphqlTransportWs;
    let mut stream = Socket::new(schema, rx, protocol)
        .options(&http::WebSocketOptions::default().max_operations(2));
    let send = |message: Value| {
        tx.unbounded_send(serde_json::to_string(&message).unwrap())
            .unwrap();
    };
    send(value!({ "type": "connection_init" }));
    stream.next().await.unwrap();
    for id in 0..5_000 {
        let payload = value!({ "query": "{ value }" });
        send(value!({ "type": "subscribe", "id": id.to_string(), "payload": payload }));
        for ty in ["next", "complete"] {
            let message = stream.next().await.unwrap().into_text().unwrap();
            let message: serde_json::Value = serde_json::from_str(&message).unwrap();
            assert_eq!(message["type"], ty);
        }
    }
}

/// An operation that always has a response does not keep the others from theirs.
#[tokio::test]
async fn operations_take_turns() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn always(&self) -> impl Stream<Item = i32> {
            futures_util::stream::repeat(1)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let (tx, rx) = mpsc::unbounded();
    let mut stream = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs);
    let send = |message: Value| {
        tx.unbounded_send(serde_json::to_string(&message).unwrap())
            .unwrap();
    };
    send(value!({ "type": "connection_init" }));
    stream.next().await.unwrap();
    for id in 0..20 {
        let query = "subscription { always }";
        send(value!({ "type": "subscribe", "id": id.to_string(), "payload": { "query": query } }));
    }
    let mut counts = [0; 20];
    for _ in 0..100 {
        let message = stream.next().await.unwrap().into_text().unwrap();
        let message: serde_json::Value = serde_json::from_str(&message).unwrap();
        counts[message["id"].as_str().unwrap().parse::<usize>().unwrap()] += 1;
    }
    assert_eq!(counts, [5; 20]);
}

#[tokio::test]
async fn a_client_that_never_pauses_gets_its_answers() {
    // Of the second one each message has an answer.
    for message in [r#"{"type":"pong"}"#, r#"{"type":"ping"}"#] {
        never_pauses(message).await;
    }
}

async fn never_pauses(message: &'static str) {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sent = Arc::new(Mutex::new(0));
    let counted = sent.clone();
    let first = [
        r#"{"type":"connection_init"}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{ value }"}}"#,
    ];
    let messages = first
        .into_iter()
        .chain(std::iter::repeat_n(message, 10_000))
        .inspect(move |_| *counted.lock().unwrap() += 1);
    let messages = futures_util::stream::iter(messages);
    let mut stream = Socket::new(schema, messages, WebSocketProtocols::GraphqlTransportWs);

    for (kind, most) in [("connection_ack", 1), ("next", 200), ("complete", 400)] {
        while !stream
            .next()
            .await
            .unwrap()
            .into_text()
            .unwrap()
            .contains(kind)
        {}
        let sent = *sent.lock().unwrap();
        assert!(sent <= most, "{kind} after {sent} messages");
    }
}

#[tokio::test]
async fn an_id_has_a_length_limit() {
    let schema = Schema::new(AnyQuery, EmptyMutation, EmptySubscription).unwrap();
    for (length, code) in [(1024, None), (1025, Some(4400))] {
        let id = "a".repeat(length);
        let subscribe =
            value!({ "type": "subscribe", "id": id, "payload": { "query": "{ value }" } });
        let messages = [value!({ "type": "connection_init" }), subscribe]
            .map(|message| serde_json::to_string(&message).unwrap());
        let messages = futures_util::stream::iter(messages);
        let protocol = WebSocketProtocols::GraphqlTransportWs;
        let mut stream = Socket::new(schema.clone(), messages, protocol);
        stream.next().await.unwrap();
        match (stream.next().await, code) {
            (Some(WsMessage::Close(closed, _)), Some(code)) => assert_eq!(closed.code(), code),
            (_, None) => {}
            (message, _) => panic!("{message:?}"),
        }
    }
}

struct AnyQuery;

#[Object]
impl AnyQuery {
    async fn value(&self) -> i32 {
        10
    }
}

/// A client that says nothing more is noticed also if there was no answer to the
/// last thing it said.
#[tokio::test(start_paused = true)]
async fn a_client_that_went_silent_is_closed() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn never(&self) -> impl Stream<Item = i32> {
            futures_util::stream::pending()
        }
    }

    for last in [
        r#"{"type":"subscribe","id":"1","payload":{"query":"subscription { never }"}}"#,
        r#"{"type":"complete","id":"1"}"#,
        r#"{"type":"pong"}"#,
    ] {
        let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
        let (tx, rx) = mpsc::unbounded();
        let mut socket = Socket::new(schema, rx, WebSocketProtocols::GraphqlTransportWs)
            .options(&http::WebSocketOptions::default().keepalive_interval(Duration::from_secs(3)))
            .start_timers(&Runtime::tokio());
        tx.unbounded_send(r#"{"type":"connection_init"}"#.to_string())
            .unwrap();
        assert!(matches!(socket.next().await, Some(WsMessage::Text(_))));
        let start = tokio::time::Instant::now();
        tx.unbounded_send(last.to_string()).unwrap();
        assert_eq!(socket.next().await, text(r#"{"type":"ping"}"#));
        let end = tokio::time::timeout(Duration::from_secs(60), socket.next()).await;
        let timeout = WsMessage::Close(WsCloseCode::Timeout, "timeout".into());
        assert_eq!(end, Ok(Some(timeout)));
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "{last}: {:?}",
            start.elapsed()
        );
    }
}
