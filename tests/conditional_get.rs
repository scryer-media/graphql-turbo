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
    let options = on().credential_headers(["x-api-key"]);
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
