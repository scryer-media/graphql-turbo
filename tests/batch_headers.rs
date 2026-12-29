// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The headers of the HTTP response to a batch, which come from all of its responses.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    BatchRequest, BatchResponse, Context, EmptyMutation, EmptySubscription, Object, Request,
    Response, Schema, ServerError, Value,
    http::{HeaderMap, HeaderName, HeaderValue},
};

type Headers = &'static [(&'static str, &'static str)];

fn response(headers: Headers) -> Response {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(*name, HeaderValue::from_static(value));
    }
    Response::new(Value::from(1)).http_headers(map)
}

fn batch(responses: &[Headers]) -> BatchResponse {
    let responses = responses.iter().map(|headers| response(headers));
    BatchResponse::Batch(responses.collect())
}

fn values(headers: &HeaderMap, name: &str) -> Vec<String> {
    let values = headers.get_all(name).iter();
    values
        .map(|value| value.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_batch_has_the_headers_of_all_its_responses() {
    for (name, responses, expected) in [
        (
            "set-cookie",
            &[
                &[("set-cookie", "a=1"), ("set-cookie", "a=2")][..],
                &[],
                &[("set-cookie", "b=2")],
                &[("set-cookie", "b=2")],
            ][..],
            &["a=1", "a=2", "b=2", "b=2"][..],
        ),
        (
            "vary",
            &[
                &[("vary", "cookie")],
                &[("vary", "x-tenant")],
                &[("vary", "Cookie")],
                &[("vary", "cookie, x-user,x-tenant , origin")],
            ],
            &["cookie", "x-tenant", "x-user, origin"],
        ),
        (
            "cache-control",
            &[
                &[("cache-control", "private")],
                &[("cache-control", "max-age=60")],
                &[("cache-control", "max-age=60")],
            ],
            &["private", "max-age=60"],
        ),
        (
            "link",
            &[&[("link", "</a>; rel=a")], &[("link", "</b>; rel=b")]],
            &["</a>; rel=a", "</b>; rel=b"],
        ),
        (
            "www-authenticate",
            &[
                &[("www-authenticate", "Basic")],
                &[("www-authenticate", "Bearer")],
            ],
            &["Basic", "Bearer"],
        ),
        (
            "warning",
            &[&[("warning", "199 - a")], &[("warning", "199 - b")]],
            &["199 - a", "199 - b"],
        ),
        // There is only one of these, and the last response decides.
        (
            "location",
            &[&[("location", "/a")], &[("location", "/b")], &[]],
            &["/b"],
        ),
        (
            "content-language",
            &[&[("content-language", "de")], &[("content-language", "en")]],
            &["en"],
        ),
        (
            "x-own",
            &[
                &[("x-own", "1"), ("x-own", "2"), ("x-own", "3")],
                &[("x-own", "4"), ("x-own", "5")],
            ],
            &["4", "5"],
        ),
    ] {
        let batch = batch(responses);
        assert_eq!(values(&batch.http_headers(), name), expected);
        let pairs: Vec<_> = batch.http_headers_iter().collect();
        let expected_pairs: Vec<_> = expected
            .iter()
            .map(|value| {
                let name = HeaderName::from_static(name);
                (name, HeaderValue::from_static(value))
            })
            .collect();
        assert_eq!(pairs, expected_pairs);
        assert_eq!(values(batch.into_http().headers(), name), expected);
    }
}

#[test]
fn one_response_keeps_every_value() {
    const HEADERS: Headers = &[
        ("set-cookie", "a=1"),
        ("set-cookie", "b=2"),
        ("x-own", "1"),
        ("x-own", "2"),
    ];
    let one = BatchResponse::Single(response(HEADERS));
    let pairs = one.http_headers_iter().map(|(name, value)| {
        let value = value.to_str().unwrap().to_string();
        (name.to_string(), value)
    });
    let mut pairs: Vec<_> = pairs.collect();
    pairs.sort();
    let expected = HEADERS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()));
    assert_eq!(pairs, expected.collect::<Vec<_>>());
    let sent = one.into_http();
    assert_eq!(values(sent.headers(), "set-cookie"), ["a=1", "b=2"]);
    assert_eq!(values(sent.headers(), "x-own"), ["1", "2"]);
}

struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn kept(&self, ctx: &Context<'_>, varies: String) -> i32 {
        ctx.append_http_header("vary", varies.clone());
        ctx.append_http_header("set-cookie", format!("{varies}=1"));
        1
    }
}

#[tokio::test]
async fn a_cache_hears_of_all_that_a_batch_depends_on() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let requests = ["cookie", "accept", "x-tenant"]
        .map(|varies| Request::new(format!(r#"{{ kept(varies: "{varies}") }}"#)));
    let response = schema.execute_batch(BatchRequest::Batch(requests.into()));
    let response = response.await.into_http();
    let headers = response.headers();
    assert_eq!(values(headers, "cache-control"), ["max-age=60"]);
    assert_eq!(values(headers, "vary"), ["cookie", "accept", "x-tenant"]);
    assert_eq!(
        values(headers, "set-cookie"),
        ["cookie=1", "accept=1", "x-tenant=1"]
    );
}

#[test]
fn the_headers_for_another_body_are_those_of_the_json() {
    const HEADERS: Headers = &[
        ("content-type", "text/plain"),
        ("content-length", "1"),
        ("cache-control", "max-age=5"),
        ("set-cookie", "a=1"),
        ("set-cookie", "b=2"),
    ];
    let mut one = response(HEADERS);
    let headers = one.take_headers_beside_body();
    assert!(!headers.contains_key("content-type") && !headers.contains_key("content-length"));
    assert_eq!(values(&headers, "cache-control"), ["max-age=5"]);
    assert_eq!(values(&headers, "vary"), ["accept"]);
    assert_eq!(values(&headers, "set-cookie"), ["a=1", "b=2"]);
    assert!(one.http_headers.is_empty());
    assert_eq!(one.data, Value::from(1));

    let mut failed = Response::from_errors(vec![ServerError::new("no", None)]);
    let headers = failed.take_headers_beside_body();
    assert_eq!(values(&headers, "cache-control"), ["no-store"]);
    assert_eq!(values(&headers, "vary"), ["accept"]);
}

/// Whatever one of its responses says, a batch with an error is not kept.
#[test]
fn a_batch_with_an_error_is_never_kept() {
    let mut failed = response(&[("cache-control", "public, max-age=5"), ("vary", "x-tenant")]);
    failed.errors = vec![ServerError::new("no", None)];
    let kept = response(&[("cache-control", "public, max-age=60")]);
    let headers = BatchResponse::Batch(vec![kept, failed]).into_http();
    let headers = headers.headers();
    assert_eq!(values(headers, "cache-control"), ["no-store"]);
    assert_eq!(values(headers, "vary"), ["x-tenant", "accept"]);
}
