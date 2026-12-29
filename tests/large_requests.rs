// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a client may need at its largest is there for a schema whose setters allow it.

#![cfg(feature = "resolvers")]

use futures_channel::mpsc;
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::*;

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

struct Row(i32);

#[Object]
impl Row {
    async fn id(&self) -> i32 {
        self.0
    }

    /// Filters what is below a row by a list of ids.
    async fn children(&self, ids: Vec<i32>) -> bool {
        ids.contains(&self.0)
    }

    async fn broken(&self) -> Result<Option<i32>> {
        Err("There is nothing for this row".into())
    }

    async fn text(&self) -> String {
        "a".repeat(4_000)
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self, count: i32) -> Vec<Row> {
        (0..count).map(Row).collect()
    }

    async fn total(&self, numbers: Vec<i32>) -> usize {
        numbers.len()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn row(&self, id: i32) -> impl Stream<Item = i32> {
        stream::iter([id]).chain(stream::pending())
    }
}

type Large = Schema<Query, EmptyMutation, Subscription>;

fn build() -> SchemaBuilder<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription)
}

fn schema() -> Large {
    build().finish().unwrap()
}

/// The operation of a generated client with 50,000 fields, and a batch of 1,000
/// operations with 200 fields each.
#[tokio::test]
async fn an_operation_of_many_fields() {
    let fields = |count: i32| -> String { (0..count).map(|n| format!("f{n}: id ")).collect() };
    let query = |count| Request::new(format!("{{ rows(count: 1) {{ {} }} }}", fields(count)));
    let schema = build()
        .limit_document_items(250_000)
        .limit_selections(250_000)
        .finish()
        .unwrap();
    let data = schema.execute(query(50_000)).await;
    assert_eq!(data.errors, []);

    let batch = (0..1_000).map(|_| query(200)).collect();
    let response = schema.execute_batch(BatchRequest::Batch(batch)).await;
    assert!(response.is_ok());
}

/// 1,000,000 numbers for one field, and 1,000 ids for a field of 5,000 rows.
#[tokio::test]
async fn a_lot_of_input() {
    let numbers = |count| Variables::from_value(value!({ "n": (vec![1; count]) }));
    let request = Request::new("query($n: [Int!]!) { total(numbers: $n) }");
    let schema = build().limit_input_values(10_000_000).finish().unwrap();
    let response = schema.execute(request.variables(numbers(1_000_000))).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "total": 1_000_000 }));

    let request = Request::new("query($n: [Int!]!) { rows(count: 5000) { children(ids: $n) } }");
    let response = schema.execute(request.variables(numbers(1_000))).await;
    assert_eq!(response.errors, []);
}

/// An export of 80 MB, and 20,000 rows of which each has an error.
#[tokio::test]
async fn a_lot_of_output() {
    let schema = build()
        .limit_response_bytes(100_000_000)
        .limit_execution_errors(20_000)
        .finish()
        .unwrap();
    let response = schema.execute("{ rows(count: 20000) { id text } }").await;
    assert_eq!(response.errors, []);
    let response = schema.execute("{ rows(count: 20000) { id broken } }").await;
    assert_eq!(response.errors.len(), 20_000);
    assert!(response.errors.iter().all(|error| error.code.is_none()));
    assert!(!response.is_request_error());
}

/// A page with a subscription for each of 5,000 rows, over one connection, with ids
/// that say what they are for.
#[tokio::test]
async fn a_lot_of_subscriptions() {
    let (tx, rx) = mpsc::unbounded();
    let protocol = http::WebSocketProtocols::GraphqlTransportWs;
    let mut socket = Socket::new(schema(), rx, protocol)
        .options(&http::WebSocketOptions::default().max_operations(5_000));
    let send = |message: Value| {
        let message = serde_json::to_string(&message).unwrap();
        tx.unbounded_send(message).unwrap();
    };
    send(value!({ "type": "connection_init" }));
    socket.next().await.unwrap();
    let prefix = "a/page/of/rows/".repeat(30);
    for id in 0..5_000 {
        let payload = value!({
            "query": "subscription($id: Int!) { row(id: $id) }",
            "variables": { "id": id },
        });
        let id = format!("{prefix}{id}");
        send(value!({ "type": "subscribe", "id": id, "payload": payload }));
    }
    let mut seen = vec![false; 5_000];
    for _ in 0..5_000 {
        let message = socket.next().await.unwrap().into_text().unwrap();
        let message: serde_json::Value = serde_json::from_str(&message).unwrap();
        assert_eq!(message["type"], "next");
        let row = message["payload"]["data"]["row"].as_u64().unwrap();
        assert_eq!(message["id"], format!("{prefix}{row}"));
        seen[row as usize] = true;
    }
    assert!(seen.iter().all(|seen| *seen));
}
