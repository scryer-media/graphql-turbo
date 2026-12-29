// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `@defer` with the types of axum. What the parts are is tested in the core crate.

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::State,
    http::{Request, Response},
    routing::post,
};
use futures_util::{FutureExt, StreamExt};
use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema, Value, json, value};
use graphql_turbo_axum::{GraphQL, GraphQLRequest, GraphQLResponse};
use tokio::sync::Semaphore;
use tower_service::Service;

const ACCEPT: &str = "multipart/mixed;incrementalSpec=v0.2, application/graphql-response+json";

struct Query(Arc<Semaphore>);

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn slow(&self) -> i32 {
        let gate = self.0.clone();
        gate.acquire().await.unwrap().forget();
        2
    }
}

type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;

fn schema(gate: &Arc<Semaphore>) -> AppSchema {
    Schema::new(Query(gate.clone()), EmptyMutation, EmptySubscription).unwrap()
}

fn request() -> Request<Body> {
    Request::post("/")
        .header("accept", ACCEPT)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"query":"{ value ... @defer { slow } }"}"#))
        .unwrap()
}

async fn ask(gate: &Arc<Semaphore>) -> Response<Body> {
    GraphQL::new(schema(gate)).call(request()).await.unwrap()
}

/// The payloads of some parts, each with the boundary after it.
fn payloads(sent: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(sent).unwrap();
    let parts = text.split("\r\n\r\n").skip(1);
    let bodies = parts.map(|part| part.split("\r\n---").next().unwrap());
    bodies.map(|body| json::from_str(body).unwrap()).collect()
}

#[tokio::test]
async fn a_part_is_sent_when_it_is_there() {
    let gate = Arc::new(Semaphore::new(0));
    let response = ask(&gate).await;
    assert_eq!(response.status(), 200);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "multipart/mixed; boundary=\"-\"");
    assert_eq!(headers["cache-control"], "no-store");
    assert!(!headers.contains_key("content-length"));

    let mut body = response.into_body().into_data_stream();
    let mut sent = Vec::new();
    while let Some(piece) = body.next().now_or_never() {
        sent.extend_from_slice(&piece.unwrap().unwrap());
    }
    let first = value!({
        "data": { "value": 1 },
        "pending": [{ "id": "0", "path": [] }],
        "hasNext": true,
    });
    assert_eq!(payloads(&sent), [first]);

    gate.add_permits(1);
    let mut sent = Vec::new();
    while let Some(piece) = body.next().await {
        sent.extend_from_slice(&piece.unwrap());
    }
    assert!(sent.ends_with(b"}\r\n-----\r\n"));
    let last = value!({
        "incremental": [{ "id": "0", "data": { "slow": 2 } }],
        "completed": [{ "id": "0" }],
        "hasNext": false,
    });
    assert_eq!(payloads(&sent), [last]);
}

/// The server drops the body when the client goes away.
#[tokio::test]
async fn dropping_the_body_drops_the_work() {
    let gate = Arc::new(Semaphore::new(0));
    let mut body = ask(&gate).await.into_body().into_data_stream();
    let idle = Arc::strong_count(&gate);
    while body.next().now_or_never().is_some() {}
    assert_eq!(Arc::strong_count(&gate), idle + 1);
    drop(body);
    // The schema of the service is gone with it.
    assert_eq!(Arc::strong_count(&gate), 1);
}

async fn handler(State(schema): State<AppSchema>, request: GraphQLRequest) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}

/// A handler of a program that calls `execute` has one response, whatever the client takes.
#[tokio::test]
async fn an_extractor_has_no_parts() {
    let gate = Arc::new(Semaphore::new(1));
    let app = Router::new().route("/", post(handler));
    let mut app: Router = app.with_state(schema(&gate));
    let response = Service::call(&mut app, request()).await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "application/graphql-response+json; charset=utf-8"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = json::from_slice(&body).unwrap();
    assert_eq!(body, value!({ "data": { "value": 1, "slow": 2 } }));
}
