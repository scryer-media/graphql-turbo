// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

//! What the responses over HTTP are with every integration, on a server that is only in
//! memory.

use std::{error::Error as _, future, io, task::Poll, time::Duration};

use futures_util::{FutureExt, Stream, StreamExt, future::BoxFuture, stream};
use graphql_turbo::{
    AnyExecutor, Context, EmptyMutation, EmptySubscription, ErrorCode, Executor, Guard, LimitMode,
    Object, Schema, Subscription,
    http::{IncomingRequest, MultipartOptions, RequestHead, RequestOptions, ResponseBody},
    runtime::{FutureObj, Runtime, Spawn, SpawnError, Timer},
};
use http::{HeaderValue, Request, Response, request::Builder};

const LIMIT: usize = 64 * 1024;
const JSON: &str = "application/json";
const MULTIPART: &str = "multipart/form-data; boundary=b";
const ACCEPT_NEW: &str = "application/graphql-response+json";

struct Query;

#[Object]
impl Query {
    async fn value(&self, a: Option<i32>) -> i32 {
        a.unwrap_or(1)
    }

    #[graphql(cache_control(max_age = 60))]
    async fn cached(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn double(&self, n: i32) -> i32 {
        n * 2
    }

    async fn fails(&self) -> graphql_turbo::Result<Option<i32>> {
        Err("no".into())
    }

    async fn must_not_fail(&self) -> graphql_turbo::Result<i32> {
        Err("no".into())
    }

    async fn shares(&self, ctx: &Context<'_>) -> i32 {
        ctx.insert_http_header("cache-control", "public, max-age=60");
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn sets(&self, ctx: &Context<'_>) -> i32 {
        ctx.append_http_header("set-cookie", "a=1");
        ctx.append_http_header("set-cookie", "b=2");
        ctx.insert_http_header("vary", "x-tenant");
        ctx.insert_http_header("content-length", "1");
        1
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self) -> i32 {
        panic!("this must not be executed")
    }
}

struct Numbers;

#[Subscription]
impl Numbers {
    /// A number and an error, and then it ends.
    async fn few(&self) -> impl Stream<Item = graphql_turbo::Result<i32>> {
        stream::iter([Ok(1), Err("no".into())])
    }
}

/// An HTTP server that is only in memory.
struct Server {
    executor: AnyExecutor,
    options: RequestOptions,
}

impl Server {
    fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            options: RequestOptions::default(),
        }
    }

    fn options(self, options: RequestOptions) -> Self {
        Self { options, ..self }
    }

    /// The response to a request, whose body is there at once.
    fn answer(&self, request: Builder, body: &str) -> Response<String> {
        let (parts, body) = request.body(body.to_owned()).unwrap().into_parts();
        let head = RequestHead::new(
            parts.method.as_str(),
            parts.uri.query().unwrap_or_default(),
            &parts.headers,
        );
        let body = || stream::iter([Ok(body.into())]).boxed();
        let request = IncomingRequest::new(&head, self.options.clone(), &never(), body);
        let answer = async {
            let response = match async { request?.exchange().await }.await {
                Ok(exchange) => exchange.execute(self.executor.clone()).await,
                Err(refusal) => refusal.to_http(),
            };
            let (parts, body) = response.into_parts();
            let body = match body {
                ResponseBody::Full(body) => body,
                ResponseBody::Stream(parts) => parts.collect::<Vec<_>>().await.concat(),
            };
            Response::from_parts(parts, String::from_utf8(body).unwrap())
        };
        answer.now_or_never().expect("the answer waits")
    }
}

/// Nothing here needs a task or a time.
fn never() -> Runtime {
    Runtime::new(Never, Never)
}

/// The time does not go on here.
struct Never;

impl Spawn for Never {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Ok(())
    }
}

impl Timer for Never {
    fn delay(&self, _duration: Duration) -> BoxFuture<'static, ()> {
        Box::pin(future::pending())
    }
}

fn server() -> Server {
    Server::new(Schema::new(Query, Mutation, Numbers).unwrap())
}

fn options() -> RequestOptions {
    RequestOptions::default()
        .max_json_size(LIMIT)
        .multipart(MultipartOptions::default().max_file_size(LIMIT))
}

fn send(content_type: &str, encoding: Option<&str>, body: &str) -> Response<String> {
    let mut request = Request::post("/")
        .header("accept", ACCEPT_NEW)
        .header("content-type", content_type)
        .header("x-graphql-turbo-preflight", "1");
    if let Some(encoding) = encoding {
        request = request.header("content-encoding", encoding);
    }
    server().options(options()).answer(request, body)
}

/// The status and the body.
fn read(response: Response<String>) -> (u16, String) {
    (response.status().as_u16(), response.into_body())
}

fn call(accept: &str, query: &str) -> Response<String> {
    let request = Request::get(format!("/?query={query}"))
        .header("accept", accept)
        .header("x-graphql-turbo-preflight", "1");
    server().answer(request, "")
}

#[test]
fn get_only_executes_queries() {
    for (accept, content_type) in [
        ("application/json", "application/json; charset=utf-8"),
        (
            r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
            "application/graphql-response+json; charset=utf-8",
        ),
    ] {
        assert_eq!(call(accept, "%7Bvalue%7D").status(), 200);
        let refused = call(accept, "mutation%7Bchange%7D");
        assert_eq!(refused.status(), 405);
        assert_eq!(refused.headers()["allow"], "POST");
        assert_eq!(refused.headers()["content-type"], content_type);
    }
}

/// Calls the service and returns the status, the content type, whether there
/// is `data` and the code of the first error.
fn exchange(
    options: &[RequestOptions],
    accept: Option<&str>,
    method: &str,
    content_type: &str,
    body: &'static str,
) -> (u16, String, bool, Option<String>) {
    let mut request = Request::builder()
        .method(method)
        .uri("/")
        .header("content-type", content_type);
    if let Some(accept) = accept {
        request = request.header("accept", accept);
    }
    let mut server = server();
    if let [options] = options {
        server.options = options.clone();
    }
    let response = server.answer(request, body);
    let status = response.status().as_u16();
    let content_type = response.headers()["content-type"].to_str().unwrap();
    let content_type = content_type.to_string();
    let body = response.into_body();
    let code = body
        .split_once(r#""code":""#)
        .and_then(|(_, code)| code.split_once('"'))
        .map(|(code, _)| code.to_string());
    (status, content_type, body.contains(r#""data":"#), code)
}

#[test]
fn a_response_varies_with_accept() {
    let cached = call("application/json", "%7Bcached%7D");
    assert_eq!(cached.headers()["cache-control"], "max-age=60");
    assert_eq!(cached.headers()["vary"], "accept");
    let other = call("application/json", "%7Bvalue%7D");
    assert_eq!(other.headers()["cache-control"], "no-store");
}

const MIXED: &str = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;

fn values(response: &Response<String>, name: &str) -> Vec<String> {
    let values = response.headers().get_all(name).into_iter();
    values
        .map(|value| value.to_str().unwrap().to_string())
        .collect()
}

#[test]
fn parts_have_the_headers_of_the_json() {
    type Values = &'static [&'static str];
    let none: Values = &[];
    for (query, cache_control, vary, cookies) in [
        ("%7Bcached%7D", &["max-age=60"][..], &["accept"][..], none),
        ("%7Bvalue%7D", &["no-store"], &["accept"], none),
        ("%7Bfails%7D", &["no-store"], &["accept"], none),
        ("%7Bshares%20fails%7D", &["no-store"], &["accept"], none),
        (
            "%7Bsets%7D",
            &["max-age=60"],
            &["x-tenant", "accept"],
            &["a=1", "b=2"],
        ),
    ] {
        for accept in ["application/json", MIXED] {
            let response = call(accept, query);
            assert_eq!(response.status(), 200);
            assert_eq!(values(&response, "cache-control"), cache_control, "{query}");
            assert_eq!(values(&response, "vary"), vary, "{query} {accept}");
            assert_eq!(values(&response, "set-cookie"), cookies, "{query}");
        }
        let mixed = call(MIXED, query);
        let content_type = values(&mixed, "content-type");
        assert_eq!(content_type, ["multipart/mixed; boundary=graphql"]);
        assert_eq!(values(&mixed, "content-length"), none);
    }
}

#[test]
fn the_headers_accept_count_together() {
    let less = format!("{MIXED};q=0.1");
    for (accept, content_type) in [
        (
            ["application/json", &less],
            "application/json; charset=utf-8",
        ),
        (
            [&less, "application/json"],
            "application/json; charset=utf-8",
        ),
        (["text/html", MIXED], "multipart/mixed; boundary=graphql"),
        (
            ["application/json;q=0.05", &less],
            "multipart/mixed; boundary=graphql",
        ),
        (
            ["application/graphql-response+json", &less],
            "application/graphql-response+json; charset=utf-8",
        ),
        (
            ["application/graphql-response+json;q=0", &less],
            "multipart/mixed; boundary=graphql",
        ),
    ] {
        let request = Request::post("/")
            .header("content-type", "application/json")
            .header("accept", accept[0])
            .header("accept", accept[1]);
        let response = server().answer(request, r#"{"query":"{ value }"}"#);
        assert_eq!(values(&response, "content-type"), [content_type]);
    }
    assert_eq!(call(&format!("{MIXED};q=0"), "%7Bvalue%7D").status(), 406);
}

#[test]
fn status_and_type_follow_accept() {
    const NEW: &str = "application/graphql-response+json; charset=utf-8";
    const OLD: &str = "application/json; charset=utf-8";
    const SENT: &str = "application/json";
    // The type of a response with data, and of an error.
    for (accept, data_type, error_type) in [
        (Some("application/graphql-response+json"), NEW, NEW),
        (
            Some("application/graphql-response+json, application/json;q=0.9"),
            NEW,
            NEW,
        ),
        (Some("application/json"), OLD, OLD),
        (
            Some("application/json, application/graphql-response+json;q=0.9"),
            OLD,
            NEW,
        ),
        (Some("*/*"), OLD, NEW),
        (None, OLD, NEW),
    ] {
        for (method, sent, body, status, code) in [
            ("POST", SENT, r#"{"query":"{ value }"}"#, 200, None),
            (
                "POST",
                SENT,
                r#"{"query":"{ value }","more":[{}]}"#,
                200,
                None,
            ),
            ("POST", SENT, r#"{"query":"{ fails }"}"#, 200, None),
            (
                "POST",
                SENT,
                r#"{"query":"{"}"#,
                400,
                Some("GRAPHQL_PARSE_FAILED"),
            ),
            (
                "POST",
                SENT,
                r#"{"query":"{ no }"}"#,
                422,
                Some("GRAPHQL_VALIDATION_FAILED"),
            ),
            (
                "POST",
                SENT,
                r#"{"query":"query($a:Int!){ value(a:$a) }"}"#,
                422,
                Some("BAD_USER_INPUT"),
            ),
            (
                "POST",
                SENT,
                r#"{"query":"{ value }","operationName":"A"}"#,
                422,
                Some("OPERATION_RESOLUTION_FAILURE"),
            ),
            ("POST", SENT, "{", 400, Some("INVALID_JSON")),
            ("POST", SENT, "{}", 422, Some("BAD_REQUEST")),
            ("POST", SENT, r#"{"query":1}"#, 422, Some("BAD_REQUEST")),
            ("POST", SENT, "[]", 422, Some("BAD_REQUEST")),
            ("PUT", SENT, "{}", 405, Some("METHOD_NOT_ALLOWED")),
            (
                "POST",
                "text/plain",
                "{}",
                415,
                Some("UNSUPPORTED_MEDIA_TYPE"),
            ),
        ] {
            let content_type = if code.is_none() {
                data_type
            } else {
                error_type
            };
            assert_eq!(
                exchange(&[], accept, method, sent, body),
                (
                    status,
                    content_type.to_string(),
                    code.is_none(),
                    code.map(ToString::to_string)
                ),
                "{accept:?} {method} {body}"
            );
        }
    }
    assert_eq!(
        exchange(
            &[],
            Some("text/html"),
            "POST",
            SENT,
            r#"{"query":"{ value }"}"#
        ),
        (
            406,
            NEW.to_string(),
            false,
            Some("NOT_ACCEPTABLE".to_string())
        )
    );
}

struct Guarded;

#[Object]
impl Guarded {
    async fn maybe(&self, code: Option<String>) -> graphql_turbo::Result<Option<i32>> {
        Err(refused(code))
    }

    async fn must(&self, code: Option<String>) -> graphql_turbo::Result<i32> {
        Err(refused(code))
    }

    #[graphql(guard = "Refuse(code.clone())")]
    async fn maybe_guarded(&self, code: Option<String>) -> Option<i32> {
        panic!("the guard refused {code:?}")
    }

    #[graphql(guard = "Refuse(code.clone())")]
    async fn must_guarded(&self, code: Option<String>) -> i32 {
        panic!("the guard refused {code:?}")
    }
}

struct Refuse(Option<String>);

impl Guard for Refuse {
    async fn check(&self, _ctx: &Context<'_>) -> graphql_turbo::Result<()> {
        Err(refused(self.0.clone()))
    }
}

fn refused(code: Option<String>) -> graphql_turbo::Error {
    let err = graphql_turbo::Error::new("no");
    match code {
        Some(code) => err.with_code(ErrorCode::from_wire(&code).unwrap()),
        None => err,
    }
}

/// A guard or a resolver that says why it refuses changes the code in the body, and nothing else.
#[test]
fn the_code_of_a_guard_changes_no_status_and_no_header() {
    let schema = Schema::new(Guarded, EmptyMutation, EmptySubscription).unwrap();
    let server = Server::new(schema);
    for accept in [ACCEPT_NEW, JSON, "*/*"] {
        for (field, data) in [
            ("maybe", r#"{"maybe":null}"#),
            ("must", "null"),
            ("maybeGuarded", r#"{"maybeGuarded":null}"#),
            ("mustGuarded", "null"),
        ] {
            let answer = |code: &str| {
                let body = format!(r#"{{"query":"{{ {field}(code: {code}) }}"}}"#);
                let request = Request::post("/")
                    .header("accept", accept)
                    .header("content-type", JSON);
                server.answer(request, &body)
            };
            let error = |extensions: &str| {
                format!(
                    r#"{{"errors":[{{"message":"no","locations":[{{"line":1,"column":3}}],"path":["{field}"]{extensions}}}],"data":{data}}}"#
                )
            };
            let plain = answer("null");
            assert_eq!(plain.status(), 200);
            for code in ["UNAUTHENTICATED", "FORBIDDEN"] {
                let coded = answer(&format!(r#"\"{code}\""#));
                assert_eq!(coded.status(), 200, "{accept} {code}");
                assert_eq!(coded.headers(), plain.headers(), "{accept} {code}");
                let extensions = format!(r#","extensions":{{"code":"{code}"}}"#);
                assert_eq!(coded.into_body(), error(&extensions));
            }
            assert_eq!(plain.into_body(), error(""));
        }
    }
}

#[test]
fn a_server_can_keep_the_old_status() {
    const SENT: &str = "application/json";
    let options = [RequestOptions::default()
        .legacy_status(true)
        .max_batch_size(1)];
    for (accept, body, status, code) in [
        ("*/*", r#"{"query":"{"}"#, 200, "GRAPHQL_PARSE_FAILED"),
        (
            SENT,
            r#"{"query":"{ no }"}"#,
            200,
            "GRAPHQL_VALIDATION_FAILED",
        ),
        // These are no GraphQL requests.
        (SENT, "{", 400, "INVALID_JSON"),
        (SENT, "{}", 422, "BAD_REQUEST"),
        (
            SENT,
            r#"[{"query":"{ value }"},{"query":"{ value }"}]"#,
            422,
            "BATCH_TOO_LARGE",
        ),
    ] {
        assert_eq!(
            exchange(&options, Some(accept), "POST", SENT, body),
            (
                status,
                "application/json; charset=utf-8".to_string(),
                false,
                Some(code.to_string())
            ),
            "{body}"
        );
    }
    // The client knows the newer type.
    let new = "application/graphql-response+json";
    let (status, ..) = exchange(&options, Some(new), "POST", SENT, r#"{"query":"{"}"#);
    assert_eq!(status, 400);
    // Each request of a list has its own outcome.
    let list = r#"[{"query":"{ no }"}]"#;
    let (status, content_type, ..) = exchange(&[], Some("*/*"), "POST", SENT, list);
    assert_eq!(
        (status, content_type.as_str()),
        (200, "application/json; charset=utf-8")
    );
}

/// The status, and whether there is `data` and `errors`.
fn outcome(options: &RequestOptions, accept: &str, body: &str) -> (u16, bool, bool) {
    let request = Request::post("/")
        .header("content-type", JSON)
        .header("accept", accept);
    let (status, body) = read(server().options(options.clone()).answer(request, body));
    let has = |name| body.contains(name);
    (status, has(r#""data":"#), has(r#""errors":"#))
}

#[test]
fn a_partial_success_can_have_a_status_of_its_own() {
    const PREFERS_JSON: &str = "application/json, application/graphql-response+json;q=0.9";
    let off = RequestOptions::default();
    let on = RequestOptions::default().partial_success_status(true);
    let with_legacy = on.clone().legacy_status(true);
    let partial = r#"{"query":"{ value fails }"}"#;
    let null = r#"{"query":"{ mustNotFail }"}"#;
    for (options, accept, body, status) in [
        (&on, ACCEPT_NEW, partial, 294),
        // The specification has this status also if `data` is `null`.
        (&on, ACCEPT_NEW, null, 294),
        (&with_legacy, ACCEPT_NEW, partial, 294),
        (&on, JSON, partial, 200),
        (&on, "*/*", partial, 200),
        (&on, PREFERS_JSON, partial, 200),
        (&with_legacy, JSON, partial, 200),
        (&off, ACCEPT_NEW, partial, 200),
        (&off, ACCEPT_NEW, null, 200),
    ] {
        assert_eq!(
            outcome(options, accept, body),
            (status, true, true),
            "{accept} {body}"
        );
    }
    // Only one of the two is there.
    let ok = outcome(&on, ACCEPT_NEW, r#"{"query":"{ value }"}"#);
    assert_eq!(ok, (200, true, false));
    let refused = outcome(&on, ACCEPT_NEW, r#"{"query":"{ no }"}"#);
    assert_eq!(refused, (422, false, true));
    // Each of a list has its own outcome.
    let list = outcome(&on, ACCEPT_NEW, r#"[{"query":"{ fails }"}]"#);
    assert_eq!(list, (200, true, true));

    let get = |options, accept| {
        let request = Request::get("/?query=%7Bfails%7D")
            .header("accept", accept)
            .header("x-graphql-turbo-preflight", "1");
        server().options(options).answer(request, "")
    };
    let answer = get(on.clone(), ACCEPT_NEW);
    assert_eq!(answer.status(), 294);
    assert_eq!(answer.headers()["cache-control"], "no-store");
    // The response is a part of the body here.
    assert_eq!(get(on, MIXED).status(), 200);
}

#[test]
fn a_persisted_query_that_is_missing_can_have_the_status_of_an_error() {
    let hash = "0".repeat(64);
    let body =
        format!(r#"{{"extensions":{{"persistedQuery":{{"version":1,"sha256Hash":"{hash}"}}}}}}"#);
    let off = RequestOptions::default();
    let on = RequestOptions::default().persisted_query_status(true);
    let with_legacy = on.clone().legacy_status(true);
    #[cfg_attr(not(feature = "persisted-queries"), allow(unused_mut))]
    let mut servers = vec![(server(), "PERSISTED_QUERY_NOT_SUPPORTED")];
    #[cfg(feature = "persisted-queries")]
    {
        use graphql_turbo::persisted_queries::PersistedQueries;
        let schema = Schema::build(Query, Mutation, Numbers)
            .persisted_queries(PersistedQueries::Automatic { store: None })
            .finish()
            .unwrap();
        servers.push((Server::new(schema), "PERSISTED_QUERY_NOT_FOUND"));
    }
    for (mut server, code) in servers {
        for (options, accept, status, content_type) in [
            (&off, ACCEPT_NEW, 200, ACCEPT_NEW),
            (&off, JSON, 200, JSON),
            (&off, "*/*", 200, JSON),
            (&on, ACCEPT_NEW, 422, ACCEPT_NEW),
            (&on, JSON, 422, JSON),
            (&on, "*/*", 422, ACCEPT_NEW),
            (&with_legacy, ACCEPT_NEW, 422, ACCEPT_NEW),
            (&with_legacy, JSON, 200, JSON),
        ] {
            server.options = options.clone();
            let request = Request::post("/")
                .header("content-type", JSON)
                .header("accept", accept);
            let response = server.answer(request, &body);
            assert_eq!(response.status(), status, "{code} {accept}");
            let headers = response.headers();
            let content_type = format!("{content_type}; charset=utf-8");
            assert_eq!(headers["content-type"], content_type, "{code} {accept}");
            // It is there once the client sent it.
            assert_eq!(
                headers["cache-control"],
                "private, no-cache, must-revalidate"
            );
            assert!(response.body().contains(code), "{}", response.body());
        }
    }
}

/// The server does not send the body, but its length.
#[test]
fn head_has_the_answer_of_get() {
    let options = RequestOptions::default()
        .allow_head(true)
        .conditional_get(true);
    let answer = |options: &RequestOptions, method: &str, query: &str, tag: Option<&str>| {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/?query={query}"))
            .header("x-graphql-turbo-preflight", "1");
        if let Some(tag) = tag {
            request = request.header("if-none-match", tag);
        }
        server().options(options.clone()).answer(request, "")
    };
    for (query, status) in [
        ("%7Bcached%7D", 200),
        ("%7Bsets%7D", 200),
        ("%7Bfails%7D", 200),
        ("%7Bno%7D", 422),
        ("%7B", 400),
        ("mutation%7Bchange%7D", 405),
    ] {
        let get = answer(&options, "GET", query, None);
        let head = answer(&options, "HEAD", query, None);
        assert_eq!(head.status(), status, "{query}");
        assert_eq!(head.status(), get.status(), "{query}");
        assert_eq!(head.headers(), get.headers(), "{query}");
        assert_eq!(head.body(), get.body(), "{query}");
    }
    let head = answer(&options, "HEAD", "%7Bcached%7D", None);
    let tag = head.headers()["etag"].to_str().unwrap();
    let again = answer(&options, "HEAD", "%7Bcached%7D", Some(tag));
    assert_eq!(again.status(), 304);

    let refused = answer(&RequestOptions::default(), "HEAD", "%7Bcached%7D", None);
    assert_eq!(refused.status(), 405);
    let request = Request::head("/?query=%7Bcached%7D");
    let refused = server().options(options).answer(request, "");
    assert_eq!(refused.status(), 400);
}

/// These are held to before there is a request that could have a mode.
#[test]
fn the_limits_of_a_body_are_the_same_in_each_mode() {
    let values = "1,".repeat(99) + "1";
    let batch = r#"{"query":"{ value }"},"#.repeat(2) + r#"{"query":"{ value }"}"#;
    for mode in [LimitMode::Strict, LimitMode::SafeMax] {
        for (body, status, code) in [
            (" ".repeat(LIMIT + 1), 413, "PAYLOAD_TOO_LARGE"),
            (
                format!(r#"{{"query":"{{ value }}","variables":{{"n":[{values}]}}}}"#),
                413,
                "TOO_MANY_JSON_VALUES",
            ),
            (format!("[{batch}]"), 422, "BATCH_TOO_LARGE"),
        ] {
            let schema = Schema::build(Query, Mutation, Numbers).limit_mode(mode);
            let options = options().max_json_values(50).max_batch_size(2);
            let server = Server::new(schema.finish().unwrap()).options(options);
            let request = Request::post("/")
                .header("accept", ACCEPT_NEW)
                .header("content-type", JSON);
            let (sent, body) = read(server.answer(request, &body));
            assert_eq!(sent, status, "{mode:?}: {body}");
            assert!(body.contains(code), "{mode:?}: {body}");
        }
    }
}

/// The JSON in a URL has as many values as that in a body.
#[test]
fn the_values_in_a_url_are_counted() {
    let server = server().options(RequestOptions::default().max_json_values(2));
    let get = |parameter: &str| {
        let uri = format!("/?query=%7Bvalue%7D&{parameter}");
        let request = Request::get(uri).header("x-graphql-turbo-preflight", "1");
        server.answer(request, "")
    };
    for name in ["variables", "extensions"] {
        let (status, _) = read(get(&format!("{name}=%7B%22b%22:1%7D")));
        assert_eq!(status, 200, "{name}");
        let (status, body) = read(get(&format!("{name}=%7B%22b%22:%5B1%5D%7D")));
        assert_eq!(status, 413, "{name}");
        assert!(body.contains("TOO_MANY_JSON_VALUES"), "{body}");
    }
}

#[test]
fn a_compressed_body_that_nothing_decodes_is_refused() {
    // A body in parts is read only with the feature for it.
    let content_types: &[&str] = if cfg!(feature = "multipart") {
        &[JSON, MULTIPART]
    } else {
        &[JSON]
    };
    for &content_type in content_types {
        for encoding in ["gzip", "br", "zstd", "deflate", "identity, gzip"] {
            let response = send(content_type, Some(encoding), "compressed");
            assert_eq!(response.headers()["accept-encoding"], "identity");
            assert_eq!(response.headers()["cache-control"], "no-store");
            let (status, body) = read(response);
            assert_eq!(status, 415, "{body}");
            assert!(
                body.contains(r#""code":"UNSUPPORTED_CONTENT_ENCODING""#),
                "{body}"
            );
        }
    }
    let response = send(JSON, Some("identity"), r#"{"query":"{ value }"}"#);
    assert_eq!(response.status(), 200);
}

#[test]
fn refusals_say_whether_they_can_be_kept() {
    /// No field of it has a max age, so an answer says nothing of being kept.
    struct Plain;

    #[Object]
    impl Plain {
        async fn value(&self) -> i32 {
            1
        }
    }

    let server = Server::new(Schema::new(Plain, EmptyMutation, EmptySubscription).unwrap());
    for (body, status, cache_control) in [
        (r#"{"query":"{ value }"}"#, 200, None),
        (r#"{"query":"{ missing }"}"#, 422, Some("no-store")),
        (r#"{"query""#, 400, Some("no-store")),
        (
            r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"00"}}}"#,
            200,
            Some("private, no-cache, must-revalidate"),
        ),
    ] {
        let request = Request::post("/")
            .header("accept", ACCEPT_NEW)
            .header("content-type", JSON);
        let response = server.answer(request, body);
        assert_eq!(response.status(), status, "{body}");
        let value = response.headers().get("cache-control");
        assert_eq!(
            value.map(|value| value.to_str().unwrap()),
            cache_control,
            "{body}"
        );
    }
}

/// The parts are those of the protocol that the client asked for by its version.
#[test]
fn each_part_has_its_response_as_the_payload() {
    const EVENTS: &str = concat!(
        "--graphql\r\nContent-Type: application/json\r\n\r\n",
        r#"{"payload":{"data":{"few":1}}}"#,
        "\r\n--graphql\r\nContent-Type: application/json\r\n\r\n",
        r#"{"payload":{"errors":[{"message":"no","locations":[{"line":1,"column":16}],"path":["few"]}],"data":null}}"#,
        "\r\n--graphql--\r\n",
    );
    const ANSWER: &str = concat!(
        "--graphql\r\nContent-Type: application/json\r\n\r\n",
        r#"{"payload":{"data":{"value":1}}}"#,
        "\r\n--graphql--\r\n",
    );
    let post = Request::post("/").header("content-type", JSON);
    let get = Request::get("/?query=%7B%20value%20%7D").header("x-graphql-turbo-preflight", "1");
    let few = r#"{"query":"subscription { few }"}"#;
    for (request, body, expected) in [(post, few, EVENTS), (get, "", ANSWER)] {
        let accept = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
        let response = server().answer(request.header("accept", accept), body);
        assert_eq!(read(response), (200, expected.to_string()));
    }
}

#[test]
fn an_empty_parameter_is_as_good_as_none() {
    for (parameters, status) in [
        ("&variables=&extensions=&operationName=", 200),
        ("&operationName=null", 422),
    ] {
        let request = Request::get(format!("/?query=%7Bvalue%7D{parameters}"))
            .header("x-graphql-turbo-preflight", "1");
        let response = server().answer(request, "");
        assert_eq!(response.status(), status, "{parameters}");
    }
}

/// A handler that takes one request refuses a list in the type that the client asked for.
#[test]
fn a_refusal_has_the_type_that_was_asked_for() {
    let list = r#"[{"query":"{ value }"}]"#;
    for (accept, content_type) in [
        (JSON, "application/json; charset=utf-8"),
        (
            ACCEPT_NEW,
            "application/graphql-response+json; charset=utf-8",
        ),
    ] {
        for body in ["{", list] {
            let head = RequestHead::new("POST", "", [("content-type", JSON), ("accept", accept)]);
            let body = || stream::iter([Ok(body.into())]).boxed();
            let request = IncomingRequest::new(&head, RequestOptions::default(), &never(), body);
            let request = request.ok().unwrap().single().now_or_never().unwrap();
            let refused = request.err().unwrap().to_http();
            assert_eq!(refused.headers()["content-type"], content_type);
        }
    }
}

/// A refusal says what is wrong, and nothing of what the client sent.
#[test]
fn the_input_is_not_in_a_refusal() {
    let none = ("x-other", "");
    let json = ("content-type", JSON);
    let preflight = ("x-graphql-turbo-preflight", "1");
    let from_a_page = "This request could come from any web page.";
    let content_type = "The content type has to be ";
    let variables = "Invalid request: the parameter `variables` is invalid: ";
    let batch = "Batch requests are not supported";
    let method = "GraphQL only supports GET and POST requests";
    for (method, query, headers, body, status, message) in [
        (
            "GET",
            "variables=%7Bhunter2",
            [preflight, none],
            "",
            400,
            variables,
        ),
        ("GET", "query=hunter2", [none, none], "", 400, from_a_page),
        (
            "POST",
            "",
            [json, none],
            "{hunter2",
            400,
            "Invalid request: ",
        ),
        (
            "POST",
            "",
            [json, none],
            r#"[{"query":"{ hunter2 }"},"#,
            422,
            batch,
        ),
        ("POST", "", [none, none], "{hunter2", 415, content_type),
        (
            "POST",
            "",
            [("content-type", "text/plain"), none],
            "{hunter2",
            415,
            content_type,
        ),
        ("PUT", "", [none, none], "", 405, method),
        ("POST", "", [json, ("accept", "text/html")], "", 406, ""),
    ] {
        let head = RequestHead::new(method, query, headers);
        let body = || stream::iter([Ok(body.into())]).boxed();
        let request = async {
            let request = IncomingRequest::new(&head, RequestOptions::default(), &never(), body);
            request?.single().await
        };
        let refused = request.now_or_never().unwrap().err().unwrap().to_http();
        assert_eq!(refused.status(), status, "{head:?}");
        let allow = refused.headers().get("allow").map(|value| value.as_bytes());
        assert_eq!(
            allow,
            (status == 405).then_some(&b"GET, POST"[..]),
            "{head:?}"
        );
        let ResponseBody::Full(body) = refused.into_body() else {
            panic!("the refusal is a stream");
        };
        let body = String::from_utf8(body).unwrap();
        let expected = format!(r#"{{"errors":[{{"message":"{message}"#);
        assert!(body.starts_with(&expected), "{body}");
        assert!(!body.contains("hunter2"), "{body}");
    }
}

/// A body that was read to its end is not asked again when the request is refused, and there
/// is no rest of it.
#[test]
fn a_body_that_ended_is_left_alone() {
    let form =
        "--b\r\ncontent-disposition: form-data; name=\"operations\"\r\n\r\n{hunter2\r\n--b--\r\n";
    let too_early = "--b\r\ncontent-disposition: form-data; name=\"operations\"\r\n\r\n{";
    for (content_type, body) in [
        (JSON, ""),
        (JSON, "{hunter2"),
        ("text/plain", "{hunter2"),
        (MULTIPART, ""),
        (MULTIPART, form),
        (MULTIPART, too_early),
    ] {
        let head = RequestHead::new(
            "POST",
            "",
            [
                ("content-type", content_type),
                ("x-graphql-turbo-preflight", "1"),
            ],
        );
        let pieces = || {
            let mut pieces = [Some(Ok(body.into())), None].into_iter();
            let next = move |_: &mut std::task::Context<'_>| {
                Poll::Ready(pieces.next().expect("asked after its end"))
            };
            stream::poll_fn(next).boxed()
        };
        let request = async {
            let options = RequestOptions::default();
            IncomingRequest::new(&head, options, &never(), pieces)?
                .batch()
                .await
        };
        let refused = request.now_or_never().unwrap();
        assert!(refused.is_err(), "{content_type} {body}");
    }
}

/// What went wrong between the server and the client is for the application, not the client.
#[test]
fn a_refusal_does_not_say_why_the_body_did_not_come() {
    // A body in parts is read only with the feature for it.
    let content_types: &[&str] = if cfg!(feature = "multipart") {
        &[JSON, MULTIPART]
    } else {
        &[JSON]
    };
    for &content_type in content_types {
        let head = RequestHead::new(
            "POST",
            "",
            [
                ("content-type", content_type),
                ("x-graphql-turbo-preflight", "1"),
            ],
        );
        let broken = || Err(io::Error::other("hunter2").into());
        let body = || stream::iter([broken()]).boxed();
        let request = async {
            let request = IncomingRequest::new(&head, RequestOptions::default(), &never(), body);
            request?.batch().await
        };
        let refusal = request.now_or_never().unwrap().err().unwrap();
        let source = refusal.error.source().map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("hunter2"));
        let refused = refusal.to_http();
        assert_eq!(refused.status(), 400);
        let ResponseBody::Full(body) = refused.into_body() else {
            panic!("the refusal is a stream");
        };
        let expected = r#"{"errors":[{"message":"The body of the request did not come whole","extensions":{"code":"BODY_NOT_RECEIVED"}}]}"#;
        assert_eq!(String::from_utf8(body).unwrap(), expected);
    }
}

/// Such a type is none that the server knows, whatever a part of it says.
#[test]
fn a_content_type_that_is_no_text_is_not_supported() {
    let content_type = "multipart/form-data; boundary=\"\u{e9}\"".as_bytes();
    let content_type = HeaderValue::from_bytes(content_type).unwrap();
    let request = Request::post("/")
        .header("content-type", content_type)
        .header("x-graphql-turbo-preflight", "1");
    let (status, body) = read(server().answer(request, r#"{"query":"{ value }"}"#));
    assert_eq!(status, 415, "{body}");
}

/// The exchange of a client that sends the hash of a query in place of its text.
#[cfg(feature = "persisted-queries")]
mod persisted_queries {
    use super::*;
    use graphql_turbo::persisted_queries::{PersistedQueries, PersistedQueryManifest};

    fn automatic() -> Server {
        let schema = Schema::build(Query, Mutation, Numbers)
            .persisted_queries(PersistedQueries::Automatic { store: None });
        Server::new(schema.finish().unwrap())
    }

    /// The status, `Cache-Control` and the body.
    fn kept(response: Response<String>) -> (u16, Option<String>, String) {
        let cache_control = response.headers().get("cache-control");
        let cache_control = cache_control.map(|value| value.to_str().unwrap().to_string());
        let (status, body) = read(response);
        (status, cache_control, body)
    }

    fn post(server: &Server, body: &str) -> (u16, Option<String>, String) {
        let request = Request::post("/")
            .header("accept", "application/json")
            .header("content-type", "application/json");
        kept(server.answer(request, body))
    }

    fn get(server: &Server, query: &str) -> (u16, Option<String>, String) {
        let request = Request::get(format!("/?{query}"))
            .header("accept", "application/json")
            .header("apollo-require-preflight", "true");
        kept(server.answer(request, ""))
    }

    const ASK_AGAIN: &str = "private, no-cache, must-revalidate";
    const NOT_FOUND: &str = r#"{"errors":[{"message":"PersistedQueryNotFound","extensions":{"code":"PERSISTED_QUERY_NOT_FOUND"}}]}"#;

    #[test]
    fn the_exchange_is_this() {
        let only_hash = r#"{"variables":{},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38"}}}"#;
        let with_text = r#"{"variables":{},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38"}},"query":"{__typename}"}"#;
        let data = r#"{"data":{"__typename":"Query"}}"#;

        let service = automatic();
        let ask_again = Some(ASK_AGAIN.to_string());
        assert_eq!(
            post(&service, only_hash),
            (200, ask_again, NOT_FOUND.to_string())
        );
        // The schema has a field with a max age, and this query has none.
        for request in [with_text, only_hash] {
            assert_eq!(
                post(&service, request),
                (200, Some("no-store".to_string()), data.to_string())
            );
        }

        let off = server();
        let body = r#"{"errors":[{"message":"PersistedQueryNotSupported","extensions":{"code":"PERSISTED_QUERY_NOT_SUPPORTED"}}]}"#;
        assert_eq!(
            post(&off, only_hash),
            (200, Some(ASK_AGAIN.to_string()), body.to_string())
        );
    }

    /// The hash of `query($n:Int!){double(n:$n)}`, percent-encoded in the extensions.
    const EXTENSIONS: &str = "extensions=%7B%22persistedQuery%22%3A%7B%22version%22%3A1%2C%22sha256Hash%22%3A%22HASH%22%7D%7D";

    #[test]
    fn a_hash_in_a_url() {
        let service = automatic();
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
            get(&service, &only_hash(1)),
            (200, Some(ASK_AGAIN.to_string()), NOT_FOUND.to_string())
        );
        let with_text = format!(
            "{}&query=query(%24n%3AInt!)%7Bdouble(n%3A%24n)%7D",
            only_hash(1)
        );
        assert_eq!(get(&service, &with_text), found(2));
        assert_eq!(get(&service, &only_hash(4)), found(8));
        // It is the same query for a request of the other method.
        let body = r#"{"variables":{"n":5},"extensions":{"persistedQuery":{"version":1,"sha256Hash":"4da6b654ee580321f9b48403d001a58c0d1601d0e6699fe6717173bb0cb0e6ea"}}}"#;
        assert_eq!(post(&service, body), found(10));
    }

    #[test]
    fn a_refusal_is_not_kept() {
        let schema = Schema::build(Query, Mutation, Numbers)
            .persisted_queries(PersistedQueries::Allowlist { ad_hoc: false })
            .finish()
            .unwrap();
        let manifest = r#"{"version":1,"operations":[{"id":"e906a96db0b7c64fc88d011cd0232db6720b009a5d16792e51181016c2360e7c","body":"mutation{change}"}]}"#;
        let manifest: PersistedQueryManifest =
            graphql_turbo::json::from_slice(manifest.as_bytes()).unwrap();
        schema.load_persisted_queries(manifest).unwrap();
        let service = Server::new(schema);
        let no_store = || Some("no-store".to_string());

        // A listed mutation still needs `POST`.
        let listed = EXTENSIONS.replace(
            "HASH",
            "e906a96db0b7c64fc88d011cd0232db6720b009a5d16792e51181016c2360e7c",
        );
        let (status, cache_control, body) = get(&service, &listed);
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
            let (actual, cache_control, body) = get(&service, &extensions);
            assert_eq!((actual, cache_control), (status, no_store()));
            assert!(body.contains(&format!(r#""code":"{code}""#)), "{body}");
        }
    }

    #[test]
    fn a_client_that_has_the_answer_gets_no_body() {
        let service = automatic().options(RequestOptions::default().conditional_get(true));
        let query = "/?query=%7Bdouble(n%3A2)%7D";
        let request = |tag: Option<&HeaderValue>| {
            let request = Request::get(query)
                .header("accept", "application/json")
                .header("apollo-require-preflight", "true");
            match tag {
                Some(tag) => request.header("if-none-match", tag),
                None => request,
            }
        };
        let first = service.answer(request(None), "");
        let tag = first.headers()["etag"].clone();
        let max_age = Some("max-age=60".to_string());
        assert_eq!(
            kept(first),
            (200, max_age.clone(), r#"{"data":{"double":4}}"#.to_string())
        );
        let second = service.answer(request(Some(&tag)), "");
        assert_eq!(second.headers()["etag"], tag);
        assert_eq!(second.headers()["vary"], "accept, authorization, cookie");
        assert!(!second.headers().contains_key("content-type"));
        assert_eq!(kept(second), (304, max_age, String::new()));

        // There is no such thing for the other method.
        let post = Request::post("/")
            .header("content-type", "application/json")
            .header("if-none-match", tag);
        let response = service.answer(post, r#"{"query":"{double(n:2)}"}"#);
        assert_eq!(response.status(), 200);
        assert!(!response.headers().contains_key("etag"));
    }
}

/// A server has one of these for each request that it is answering. What `@defer` and
/// `@stream` need is not part of it, but in a box that only a client gets that accepts parts.
#[test]
fn the_future_of_an_exchange_is_small() {
    let headers = [("accept", JSON), ("x-graphql-turbo-preflight", "1")];
    let head = RequestHead::new("GET", "query=%7Bvalue%7D", headers);
    let body = || stream::empty().boxed();
    let request = IncomingRequest::new(&head, options(), &never(), body);
    let exchange = request.map(|it| it.exchange().now_or_never().expect("the request waits"));
    let Ok(Ok(exchange)) = exchange else {
        panic!("the request is refused");
    };
    let size = size_of_val(&exchange.execute(server().executor));
    assert!(size <= 640, "{size} bytes");
}
