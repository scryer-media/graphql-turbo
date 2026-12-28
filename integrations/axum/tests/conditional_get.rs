// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The answer that a client has already, which has no body.

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema, http::RequestOptions};
use graphql_turbo_axum::GraphQL;
use tower_service::Service;

struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn double(&self, n: i32) -> i32 {
        n * 2
    }
}

#[tokio::test]
async fn a_client_that_has_the_answer_gets_no_body() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let options = RequestOptions::default().conditional_get(true);
    let mut service = GraphQL::new(schema).options(options);
    let get = || {
        Request::get("/?query=%7Bdouble(n%3A2)%7D")
            .header("cookie", "a=b")
            .header("apollo-require-preflight", "true")
    };

    let first = service.call(get().body(Body::empty()).unwrap()).await;
    let first = first.unwrap();
    assert_eq!(first.status(), 200);
    let tag = first.headers()["etag"].clone();
    let body = to_bytes(first.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body, r#"{"data":{"double":4}}"#);

    let request = get().header("if-none-match", &tag).body(Body::empty());
    let second = service.call(request.unwrap()).await.unwrap();
    assert_eq!(second.status(), 304);
    assert_eq!(second.headers()["etag"], tag);
    assert_eq!(second.headers()["cache-control"], "max-age=60, private");
    assert_eq!(second.headers()["vary"], "accept, authorization, cookie");
    assert!(!second.headers().contains_key("content-type"));
    let body = to_bytes(second.into_body(), usize::MAX).await.unwrap();
    assert!(body.is_empty());
}
