// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `@defer` with the types of actix-web. What the parts are is tested in the core crate.

use std::{future::poll_fn, pin::Pin, sync::Arc};

use actix_web::{
    App,
    body::{BoxBody, MessageBody, to_bytes},
    test, web,
};
use futures_util::FutureExt;
use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema, Value, json, value};
use graphql_turbo_actix_web::{GraphQL, GraphQLRequest, GraphQLResponse};
use tokio::sync::Semaphore;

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

fn request() -> test::TestRequest {
    test::TestRequest::post()
        .insert_header(("accept", ACCEPT))
        .insert_header(("content-type", "application/json"))
        .set_payload(r#"{"query":"{ value ... @defer { slow } }"}"#)
}

/// What is there without waiting, and whether that is the end of the body.
fn sent(body: &mut Pin<Box<BoxBody>>) -> (Vec<u8>, bool) {
    let mut sent = Vec::new();
    loop {
        match poll_fn(|cx| body.as_mut().poll_next(cx)).now_or_never() {
            Some(Some(piece)) => sent.extend_from_slice(&piece.unwrap()),
            Some(None) => return (sent, true),
            None => return (sent, false),
        }
    }
}

/// The payloads of some parts, each with the boundary after it.
fn payloads(sent: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(sent).unwrap();
    let parts = text.split("\r\n\r\n").skip(1);
    let bodies = parts.map(|part| part.split("\r\n---").next().unwrap());
    bodies.map(|body| json::from_str(body).unwrap()).collect()
}

/// A part is sent when it is there, and dropping the body, as the server does when the
/// client goes away, drops the work.
#[actix_rt::test]
async fn parts_of_a_response() {
    let gate = Arc::new(Semaphore::new(0));
    let handler = GraphQL::new(schema(&gate));
    let app = App::new().service(web::resource("/").to(handler));
    let service = test::init_service(app).await;
    let ask = || test::call_service(&service, request().to_request());

    let response = ask().await;
    assert_eq!(response.status(), 200);
    let headers = response.headers();
    let content_type = headers.get("content-type").unwrap();
    assert_eq!(content_type, "multipart/mixed; boundary=\"-\"");
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert!(!headers.contains_key("content-length"));

    let mut body = Box::pin(response.into_body());
    let (part, is_over) = sent(&mut body);
    let first = value!({
        "data": { "value": 1 },
        "pending": [{ "id": "0", "path": [] }],
        "hasNext": true,
    });
    assert_eq!((payloads(&part), is_over), (vec![first], false));

    gate.add_permits(1);
    let (part, is_over) = sent(&mut body);
    assert!(part.ends_with(b"}\r\n-----\r\n"));
    let last = value!({
        "incremental": [{ "id": "0", "data": { "slow": 2 } }],
        "completed": [{ "id": "0" }],
        "hasNext": false,
    });
    assert_eq!((payloads(&part), is_over), (vec![last], true));
    drop(body);

    let mut body = Box::pin(ask().await.into_body());
    let idle = Arc::strong_count(&gate);
    assert!(!sent(&mut body).1);
    assert_eq!(Arc::strong_count(&gate), idle + 1);
    drop(body);
    assert_eq!(Arc::strong_count(&gate), idle);
}

async fn handler(schema: web::Data<AppSchema>, request: GraphQLRequest) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}

/// A handler of a program that calls `execute` has one response, whatever the client takes.
#[actix_rt::test]
async fn an_extractor_has_no_parts() {
    let gate = Arc::new(Semaphore::new(1));
    let app = App::new()
        .app_data(web::Data::new(schema(&gate)))
        .service(web::resource("/").to(handler));
    let service = test::init_service(app).await;
    let response = test::call_service(&service, request().to_request()).await;
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/graphql-response+json; charset=utf-8"
    );
    let body = to_bytes(response.into_body()).await.unwrap();
    let body: Value = json::from_slice(&body).unwrap();
    assert_eq!(body, value!({ "data": { "value": 1, "slow": 2 } }));
}
