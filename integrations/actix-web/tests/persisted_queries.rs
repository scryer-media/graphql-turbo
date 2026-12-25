// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The exchange of a client that sends the hash of a query in place of its text.

use actix_web::{App, test, web};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Schema, http::RequestOptions,
    persisted_queries::PersistedQueries,
};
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
async fn the_exchange_is_this() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .finish()
        .unwrap();
    let app = App::new().service(web::resource("/").to(GraphQL::new(schema)));
    let service = test::init_service(app).await;

    let only_hash = r#"{"variables":{"n":1},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea"}}}"#;
    let with_text = r#"{"variables":{"n":1},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea"}},"query":"query($n:Int!){double(n:$n)}"}"#;
    // The same as the first one.
    let url = "/?variables=%7B%22n%22%3A1%7D&extensions=%7B%22persistedQuery%22%3A%7B%22version%22%3A1%2C%22sha256Hash%22%3A%224da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea%22%7D%7D";
    let not_found = r#"{"errors":[{"message":"PersistedQueryNotFound","extensions":{"code":"PERSISTED_QUERY_NOT_FOUND"}}]}"#;
    let ask_again = "private, no-cache, must-revalidate";
    let data = r#"{"data":{"double":2}}"#;

    let post = |body: &'static str| {
        test::TestRequest::post()
            .insert_header(("content-type", "application/json"))
            .set_payload(body)
    };
    let get = || {
        test::TestRequest::get()
            .uri(url)
            .insert_header(("apollo-require-preflight", "true"))
    };
    for (request, cache_control, body) in [
        (get(), ask_again, not_found),
        (post(only_hash), ask_again, not_found),
        (post(with_text), "max-age=60", data),
        (post(only_hash), "max-age=60", data),
        (get(), "max-age=60", data),
    ] {
        let request = request.insert_header(("accept", "application/json"));
        let response = test::call_service(&service, request.to_request()).await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().get("cache-control").unwrap(),
            cache_control
        );
        assert_eq!(test::read_body(response).await, body);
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
