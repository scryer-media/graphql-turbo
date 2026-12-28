// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The answer that a client has already, which has no body.

use actix_web::{App, test, web};
use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema, http::RequestOptions};
use graphql_turbo_actix_web::GraphQL;

struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn double(&self, n: i32) -> i32 {
        n * 2
    }
}

#[actix_rt::test]
async fn a_client_that_has_the_answer_gets_no_body() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let app = App::new()
        .app_data(RequestOptions::default().conditional_get(true))
        .service(web::resource("/").to(GraphQL::new(schema)));
    let service = test::init_service(app).await;
    let get = || {
        test::TestRequest::get()
            .uri("/?query=%7Bdouble(n%3A2)%7D")
            .insert_header(("cookie", "a=b"))
            .insert_header(("apollo-require-preflight", "true"))
    };

    let first = test::call_service(&service, get().to_request()).await;
    assert_eq!(first.status(), 200);
    let tag = first.headers().get("etag").unwrap().clone();
    assert_eq!(test::read_body(first).await, r#"{"data":{"double":4}}"#);

    let request = get().insert_header(("if-none-match", tag.clone()));
    let second = test::call_service(&service, request.to_request()).await;
    assert_eq!(second.status(), 304);
    for (name, value) in [
        ("etag", tag.to_str().unwrap()),
        ("cache-control", "max-age=60, private"),
        ("vary", "accept, authorization, cookie"),
    ] {
        assert_eq!(second.headers().get(name).unwrap(), value);
    }
    assert!(!second.headers().contains_key("content-type"));
    assert!(test::read_body(second).await.is_empty());
}
