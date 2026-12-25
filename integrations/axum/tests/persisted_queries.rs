// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The exchange of a client that sends the hash of a query in place of its text.

use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, Response},
};
use graphql_turbo::{
    EmptySubscription, Object, Schema,
    http::RequestOptions,
    persisted_queries::{PersistedQueries, PersistedQueryManifest},
};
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

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self) -> i32 {
        1
    }
}

type Endpoint = GraphQL;

fn automatic() -> Endpoint {
    let schema = Schema::build(Query, Mutation, EmptySubscription)
        .persisted_queries(PersistedQueries::Automatic { store: None });
    GraphQL::new(schema.finish().unwrap())
}

/// The status, `Cache-Control` and the body.
async fn read(response: Response<Body>) -> (u16, Option<String>, String) {
    let status = response.status().as_u16();
    let cache_control = response.headers().get("cache-control");
    let cache_control = cache_control.map(|value| value.to_str().unwrap().to_string());
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    (status, cache_control, body)
}

async fn post(service: &mut Endpoint, body: &'static str) -> (u16, Option<String>, String) {
    let request = Request::post("/")
        .header("accept", "application/json")
        .header("content-type", "application/json");
    let response = service.call(request.body(Body::from(body)).unwrap()).await;
    read(response.unwrap()).await
}

async fn get(service: &mut Endpoint, query: &str) -> (u16, Option<String>, String) {
    let request = Request::get(format!("/?{query}"))
        .header("accept", "application/json")
        .header("apollo-require-preflight", "true");
    let response = service.call(request.body(Body::empty()).unwrap()).await;
    read(response.unwrap()).await
}

const ASK_AGAIN: &str = "private, no-cache, must-revalidate";
const NOT_FOUND: &str = r#"{"errors":[{"message":"PersistedQueryNotFound","extensions":{"code":"PERSISTED_QUERY_NOT_FOUND"}}]}"#;

#[tokio::test]
async fn the_exchange_is_this() {
    let only_hash = r#"{"variables":{},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38"}}}"#;
    let with_text = r#"{"variables":{},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38"}},"query":"{__typename}"}"#;
    let data = r#"{"data":{"__typename":"Query"}}"#;

    let mut service = automatic();
    let ask_again = Some(ASK_AGAIN.to_string());
    assert_eq!(
        post(&mut service, only_hash).await,
        (200, ask_again, NOT_FOUND.to_string())
    );
    // The schema has a field with a max age, and this query has none.
    for request in [with_text, only_hash] {
        assert_eq!(
            post(&mut service, request).await,
            (200, Some("no-store".to_string()), data.to_string())
        );
    }

    let mut off = GraphQL::new(Schema::new(Query, Mutation, EmptySubscription).unwrap());
    let body = r#"{"errors":[{"message":"PersistedQueryNotSupported","extensions":{"code":"PERSISTED_QUERY_NOT_SUPPORTED"}}]}"#;
    assert_eq!(
        post(&mut off, only_hash).await,
        (200, Some(ASK_AGAIN.to_string()), body.to_string())
    );
}

/// The hash of `query($n:Int!){double(n:$n)}`, percent-encoded in the extensions.
const EXTENSIONS: &str = "extensions=%7B%22persistedQuery%22%3A%7B%22version%22%3A1%2C%22sha256Hash%22%3A%22HASH%22%7D%7D";

#[tokio::test]
async fn a_hash_in_a_url() {
    let mut service = automatic();
    let hash = "4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea";
    let only_hash = |n: i32| {
        let extensions = EXTENSIONS.replace("HASH", hash);
        format!("{extensions}&variables=%7B%22n%22%3A{n}%7D")
    };
    let found = |n| {
        let body = format!(r#"{{"data":{{"double":{n}}}}}"#);
        (200, Some("max-age=60".to_string()), body)
    };

    assert_eq!(
        get(&mut service, &only_hash(1)).await,
        (200, Some(ASK_AGAIN.to_string()), NOT_FOUND.to_string())
    );
    let with_text = format!(
        "{}&query=query(%24n%3AInt!)%7Bdouble(n%3A%24n)%7D",
        only_hash(1)
    );
    assert_eq!(get(&mut service, &with_text).await, found(2));
    assert_eq!(get(&mut service, &only_hash(4)).await, found(8));
    // It is the same query for a request of the other method.
    let body = r#"{"variables":{"n":5},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea"}}}"#;
    assert_eq!(post(&mut service, body).await, found(10));
}

#[tokio::test]
async fn a_refusal_is_not_kept() {
    let schema = Schema::build(Query, Mutation, EmptySubscription)
        .persisted_queries(PersistedQueries::Allowlist { ad_hoc: false })
        .finish()
        .unwrap();
    let manifest = r#"{"version":1,"operations":[{"id":"e906a96db0b7c64fc88d011cd0232db6720b009a5d16792e51181016c2360e7c","body":"mutation{change}"}]}"#;
    let manifest: PersistedQueryManifest =
        graphql_turbo::json::from_slice(manifest.as_bytes()).unwrap();
    schema.load_persisted_queries(manifest).unwrap();
    let mut service = GraphQL::new(schema);
    let no_store = || Some("no-store".to_string());

    // A listed mutation still needs `POST`.
    let listed = EXTENSIONS.replace(
        "HASH",
        "e906a96db0b7c64fc88d011cd0232db6720b009a5d16792e51181016c2360e7c",
    );
    let (status, cache_control, body) = get(&mut service, &listed).await;
    assert_eq!((status, cache_control), (405, no_store()));
    assert!(body.contains(r#""code":"METHOD_NOT_ALLOWED""#), "{body}");

    for (hash, status, code) in [
        (
            "4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea",
            422,
            "PERSISTED_QUERY_NOT_IN_LIST",
        ),
        ("0", 400, "PERSISTED_QUERY_INVALID"),
    ] {
        let extensions = EXTENSIONS.replace("HASH", hash);
        let (actual, cache_control, body) = get(&mut service, &extensions).await;
        assert_eq!((actual, cache_control), (status, no_store()));
        assert!(body.contains(&format!(r#""code":"{code}""#)), "{body}");
    }
}

#[tokio::test]
async fn a_client_that_has_the_answer_gets_no_body() {
    let mut service = automatic().options(RequestOptions::default().conditional_get(true));
    let query = "/?query=%7Bdouble(n%3A2)%7D";
    let request = |tag: Option<&HeaderValue>| {
        let mut request = Request::get(query)
            .header("accept", "application/json")
            .header("apollo-require-preflight", "true")
            .body(Body::empty())
            .unwrap();
        if let Some(tag) = tag {
            request.headers_mut().insert("if-none-match", tag.clone());
        }
        request
    };
    let first = service.call(request(None)).await.unwrap();
    let tag = first.headers()["etag"].clone();
    let max_age = Some("max-age=60".to_string());
    assert_eq!(
        read(first).await,
        (200, max_age.clone(), r#"{"data":{"double":4}}"#.to_string())
    );
    let second = service.call(request(Some(&tag))).await.unwrap();
    assert_eq!(second.headers()["etag"], tag);
    assert_eq!(second.headers()["vary"], "accept, authorization, cookie");
    assert!(!second.headers().contains_key("content-type"));
    assert_eq!(read(second).await, (304, max_age, String::new()));

    // There is no such thing for the other method.
    let mut post = Request::post("/")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"query":"{double(n:2)}"}"#))
        .unwrap();
    post.headers_mut().insert("if-none-match", tag);
    let response = service.call(post).await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(!response.headers().contains_key("etag"));
}
