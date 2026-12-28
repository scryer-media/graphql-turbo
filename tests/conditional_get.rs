// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "persisted-queries")]
//! `ETag`, `If-None-Match`, `Cache-Control` and `Vary` of a response.

use graphql_turbo::{http::RequestOptions, *};

struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn kept(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn versioned(&self, ctx: &Context<'_>) -> i32 {
        ctx.insert_http_header("etag", "\"v,1\"");
        ctx.insert_http_header("vary", "x-tenant");
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn secret(&self, ctx: &Context<'_>) -> i32 {
        ctx.insert_http_header("cache-control", "private, No-Store");
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err("no".into()))
    }

    async fn forgotten(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn shared(&self, ctx: &Context<'_>) -> i32 {
        ctx.insert_http_header("cache-control", "Public, max-age=60");
        1
    }
}

struct Plain;

#[Object]
impl Plain {
    async fn value(&self) -> i32 {
        1
    }
}

type Headers<'a> = &'a [(&'a str, &'a str)];

fn on() -> RequestOptions {
    RequestOptions::default().conditional_get(true)
}

async fn send<Q: ObjectType + 'static>(
    root: Q,
    query: &str,
    headers: Headers<'_>,
    options: &RequestOptions,
) -> ::http::Response<Vec<u8>> {
    let schema = Schema::new(root, EmptyMutation, EmptySubscription).unwrap();
    let headers = headers
        .iter()
        .map(|(name, value)| (*name, value.as_bytes()));
    let request = Request::new(query).conditional(headers, options);
    BatchResponse::from(schema.execute(request).await).into_http()
}

fn header(response: &::http::Response<Vec<u8>>, name: &str) -> String {
    let values = response.headers().get_all(name).iter();
    let values: Vec<_> = values.map(|value| value.to_str().unwrap()).collect();
    values.join(" | ")
}

#[tokio::test]
async fn it_is_off_by_default() {
    let options = RequestOptions::default();
    let response = send(Query, "{ kept }", &[("if-none-match", "*")], &options).await;
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "etag"), "");
    assert_eq!(header(&response, "cache-control"), "max-age=60");
    assert_eq!(header(&response, "vary"), "accept");
}

#[tokio::test]
async fn a_client_that_has_it_gets_no_body() {
    let first = send(Query, "{ kept }", &[], &on()).await;
    assert_eq!(first.status(), 200);
    assert_eq!(first.body(), br#"{"data":{"kept":1}}"#);
    let tag = header(&first, "etag");
    let digits = tag.strip_prefix("W/\"").and_then(|it| it.strip_suffix('"'));
    let digits = digits.unwrap();
    assert!(digits.len() == 32 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()));
    // The length of the body is in it.
    assert!(digits.ends_with(&format!("{:016x}", first.body().len())));

    let strong = tag.trim_start_matches("W/");
    let list = format!("\"a\", W/\"b,\" ,{tag}");
    for (tags, has_it) in [
        (tag.as_str(), true),
        (strong, true),
        (&list, true),
        (" * ", true),
        ("\"a\", \"b\"", false),
        ("", false),
        // Not in quotes, and without their end.
        (&digits, false),
        (&tag[..tag.len() - 1], false),
    ] {
        let response = send(Query, "{ kept }", &[("If-None-Match", tags)], &on()).await;
        assert_eq!(response.status() == 304, has_it, "{tags}");
        assert_eq!(response.body().is_empty(), has_it, "{tags}");
        assert_eq!(response.headers().contains_key("content-type"), !has_it);
        for name in ["etag", "cache-control", "vary"] {
            assert_eq!(header(&response, name), header(&first, name), "{tags}");
        }
    }

    let twice: Headers<'_> = &[("if-none-match", "\"a\""), ("if-none-match", &tag)];
    assert_eq!(send(Query, "{ kept }", twice, &on()).await.status(), 304);
}

#[tokio::test]
async fn the_tag_of_a_resolver_is_taken() {
    let response = send(Query, "{ versioned }", &[], &on()).await;
    assert_eq!(header(&response, "etag"), "\"v,1\"");
    assert_eq!(
        header(&response, "vary"),
        "x-tenant | accept, authorization, cookie"
    );
    let tags: Headers<'_> = &[("if-none-match", "\"a\", W/\"v,1\"")];
    let response = send(Query, "{ versioned }", tags, &on()).await;
    assert_eq!(response.status(), 304);
}

#[tokio::test]
async fn who_may_keep_it() {
    let any: Headers<'_> = &[("if-none-match", "*")];
    for query in ["{ fails }", "{ forgotten }", "{ secret }", "{ missing }"] {
        let response = send(Query, query, any, &on()).await;
        assert_ne!(response.status(), 304, "{query}");
        assert!(!response.body().is_empty(), "{query}");
        assert_eq!(header(&response, "etag"), "", "{query}");
        let control = header(&response, "cache-control").to_lowercase();
        assert!(control.ends_with("no-store"), "{query}: {control}");
    }
    // Also without the option.
    let response = send(Query, "{ fails }", &[], &RequestOptions::default()).await;
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "cache-control"), "no-store");

    for name in ["Authorization", "cookie"] {
        let response = send(Query, "{ kept }", &[(name, "a")], &on()).await;
        assert_eq!(header(&response, "cache-control"), "max-age=60, private");
        assert!(response.headers().contains_key("etag"));
    }
    // More headers take nothing from the ones by default.
    let options = on().also_credential_headers(["x-api-key", "Cookie"]);
    for name in ["authorization", "cookie", "X-Api-Key"] {
        let response = send(Query, "{ kept }", &[(name, "a")], &options).await;
        assert_eq!(header(&response, "cache-control"), "max-age=60, private");
        assert_eq!(
            header(&response, "vary"),
            "accept, authorization, cookie, x-api-key"
        );
    }
    let options = on().only_credential_headers(["x-api-key"]);
    let response = send(Query, "{ kept }", &[("cookie", "a")], &options).await;
    assert_eq!(header(&response, "cache-control"), "max-age=60");
    assert_eq!(header(&response, "vary"), "accept, x-api-key");
    let response = send(Query, "{ kept }", &[("x-api-key", "a")], &options).await;
    assert_eq!(header(&response, "cache-control"), "max-age=60, private");

    // The schema says nothing.
    let response = send(Plain, "{ value }", &[], &on()).await;
    assert_eq!(header(&response, "cache-control"), "no-cache");
    assert!(response.headers().contains_key("etag"));
    let response = send(Plain, "{ value }", &[("cookie", "a")], &on()).await;
    assert_eq!(header(&response, "cache-control"), "no-cache, private");
    let response = send(Plain, "{ value }", &[], &RequestOptions::default()).await;
    assert_eq!(header(&response, "cache-control"), "");
}

/// Options can be made without the function that sets them.
#[tokio::test]
async fn headers_that_are_static_are_named() {
    static HEADERS: [std::borrow::Cow<'static, str>; 1] = [std::borrow::Cow::Borrowed("x-tenant")];
    let mut options = on();
    options.credential_headers = std::borrow::Cow::Borrowed(&HEADERS);
    let response = send(Query, "{ kept }", &[], &options).await;
    assert_eq!(header(&response, "vary"), "accept, x-tenant");
}

/// What is for one client is not for others, whatever a resolver says.
#[tokio::test]
async fn a_resolver_cannot_share_what_is_for_one_client() {
    let headers: Headers<'_> = &[("authorization", "a")];
    let response = send(Query, "{ shared }", headers, &on()).await;
    let control = header(&response, "cache-control");
    assert_eq!(control, "max-age=60, private");
    let response = send(Query, "{ shared }", &[], &on()).await;
    assert_eq!(header(&response, "cache-control"), "Public, max-age=60");
}

/// Two servers with one seed have the same tags, and others do not.
#[tokio::test]
async fn servers_with_one_seed_have_the_same_tags() {
    let tag = async |options: &RequestOptions| {
        header(&send(Query, "{ kept }", &[], options).await, "etag")
    };
    let (one, other) = (on().etag_seed(1), on().etag_seed(2));
    assert_eq!(tag(&one).await, tag(&one.clone()).await);
    assert_ne!(tag(&one).await, tag(&other).await);
    assert_ne!(tag(&one).await, tag(&on()).await);
    assert_eq!(tag(&on()).await, tag(&on()).await);
    // It is not to be found in a log.
    assert!(!format!("{:?}", on().etag_seed(123_456)).contains("123"));
}

/// A field that failed takes nothing from what is said of the whole response, and
/// neither does the header of another field.
#[tokio::test]
async fn a_resolver_cannot_share_a_response_with_errors() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let request = |credentials: bool, options: &RequestOptions, query: &str| {
        let headers: Headers<'_> = if credentials {
            &[("cookie", "a=1")]
        } else {
            &[]
        };
        let headers = headers
            .iter()
            .map(|(name, value)| (*name, value.as_bytes()));
        Request::new(query)
            .variables(Variables::from_value(value!({ "n": null })))
            .conditional(headers, options)
    };
    for query in [
        "{ shared fails }",
        r#"query($n: String = "Query") { shared t: __type(name: $n) { name } }"#,
    ] {
        for (options, vary) in [
            (RequestOptions::default(), "accept"),
            (on(), "accept, authorization, cookie"),
        ] {
            for credentials in [false, true] {
                let response = schema.execute(request(credentials, &options, query)).await;
                assert!(response.is_err(), "{query}");
                let response = BatchResponse::from(response).into_http();
                assert_eq!(header(&response, "cache-control"), "no-store", "{query}");
                assert_eq!(header(&response, "vary"), vary, "{query}");
                assert_eq!(header(&response, "etag"), "", "{query}");

                // The same for a body of parts.
                let mut parts = schema.execute(request(credentials, &options, query)).await;
                let headers = parts.take_headers_beside_body();
                assert_eq!(headers["cache-control"], "no-store", "{query}");
                assert_eq!(headers["vary"], vary, "{query}");
                assert_eq!(headers.get_all("cache-control").iter().count(), 1);
            }
        }
    }
}
