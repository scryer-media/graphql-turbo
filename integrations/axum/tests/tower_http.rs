// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The layers of `tower-http` around the handler, in the order the book has them.

use std::{
    io::{Read, Write},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Response},
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{EmptyMutation, Object, Schema, Subscription, http::RequestOptions};
use graphql_turbo_axum::GraphQL;
use tower_http::{
    compression::{
        CompressionLayer,
        predicate::{DefaultPredicate, NotForContentType, Predicate},
    },
    decompression::RequestDecompressionLayer,
    limit::RequestBodyLimitLayer,
};
use tower_service::Service;

struct Query;

#[Object]
impl Query {
    async fn text(&self, of: String) -> String {
        of
    }
}

struct Numbers;

#[Subscription]
impl Numbers {
    /// One number, and then nothing for ever.
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter([7]).chain(stream::pending())
    }
}

/// What may be sent, and what may come of it.
const SENT: usize = 8 * 1024;
const DECODED: usize = 64 * 1024;

fn app() -> Router {
    let schema = Schema::new(Query, EmptyMutation, Numbers).unwrap();
    let options = RequestOptions::default().max_json_size(DECODED);

    // Streamed responses are not compressed.
    let compress = DefaultPredicate::new().and(NotForContentType::const_new("multipart/mixed"));
    let app: Router = Router::new()
        .route_service("/", GraphQL::new(schema).options(options))
        .layer(CompressionLayer::new().compress_when(compress))
        .layer(RequestDecompressionLayer::new())
        .layer(RequestBodyLimitLayer::new(SENT));
    app
}

async fn send(accept: &str, encoding: Option<&str>, body: Vec<u8>) -> Response<Body> {
    let mut request = Request::post("/")
        .header("accept", accept)
        .header("accept-encoding", "gzip")
        .header("content-type", "application/json");
    if let Some(encoding) = encoding {
        request = request.header("content-encoding", encoding);
    }
    Service::call(&mut app(), request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

async fn gunzip(response: Response<Body>) -> String {
    assert_eq!(response.headers()["content-encoding"], "gzip");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let mut text = String::new();
    GzDecoder::new(&*body).read_to_string(&mut text).unwrap();
    text
}

fn query(text: &str) -> Vec<u8> {
    format!(r#"{{"query":"{{ text(of: \"{text}\") }}"}}"#).into_bytes()
}

#[tokio::test]
async fn requests_and_responses_are_compressed() {
    let text = "a".repeat(DECODED / 2);
    let sent = gzip(&query(&text));
    let expected = format!(r#"{{"data":{{"text":"{text}"}}}}"#);

    let response = send("application/graphql-response+json", Some("gzip"), sent).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "application/graphql-response+json; charset=utf-8"
    );
    assert_eq!(gunzip(response).await, expected);
}

/// The limit of the layer counts what is sent, and that of the options what it
/// inflates to.
#[tokio::test]
async fn both_limits_hold() {
    let inflates = gzip(&query(&"a".repeat(DECODED)));
    assert!(inflates.len() < SENT);
    let response = send("application/json", Some("gzip"), inflates).await;
    assert_eq!(response.status(), 413);
    let body = gunzip(response).await;
    assert!(body.contains(&format!(r#""limit":{DECODED}"#)), "{body}");

    let response = send("application/json", None, query(&"a".repeat(SENT))).await;
    assert_eq!(response.status(), 413);
}

#[tokio::test]
async fn streams_are_not_compressed() {
    let accept = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
    let body = br#"{"query":"subscription { numbers }"}"#.to_vec();
    let response = send(accept, None, body).await;
    assert_eq!(response.status(), 200);
    assert!(!response.headers().contains_key("content-encoding"));

    let mut body = response.into_body().into_data_stream();
    let first = async {
        let mut seen = Vec::new();
        while !String::from_utf8_lossy(&seen).contains(r#""numbers":7"#) {
            seen.extend_from_slice(&body.next().await.unwrap().unwrap());
        }
    };
    // Less than the time after which the stream says that it is still there.
    tokio::time::timeout(Duration::from_secs(20), first)
        .await
        .unwrap();
}
