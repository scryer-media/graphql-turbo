// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use actix_http::Method;
use actix_web::{App, dev::Service, guard, test, web, web::Data};
use graphql_turbo::*;
use serde_json::json;
use test_utils::*;

mod test_utils;

#[actix_rt::test]
async fn test_playground() {
    let srv = test::init_service(
        App::new().service(
            web::resource("/")
                .guard(guard::Get())
                .to(test_utils::gql_playgound),
        ),
    )
    .await;
    let req = test::TestRequest::with_uri("/").to_request();
    let response = srv.call(req).await.unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert!(
        std::str::from_utf8(&actix_web::body::to_bytes(body).await.unwrap())
            .unwrap()
            .contains("graphql")
    );
}

#[actix_rt::test]
async fn test_add() {
    let srv = test::init_service(
        App::new()
            .app_data(Data::new(
                Schema::new(AddQueryRoot, EmptyMutation, EmptySubscription).unwrap(),
            ))
            .service(
                web::resource("/")
                    .guard(guard::Post())
                    .to(gql_handle_schema::<AddQueryRoot, EmptyMutation, EmptySubscription>),
            ),
    )
    .await;
    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"{ add(a: 10, b: 20) }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"add": 30}}).to_string().into_bytes()
    );
}

#[actix_rt::test]
async fn test_hello() {
    let srv = test::init_service(
        App::new()
            .app_data(Data::new(
                Schema::new(HelloQueryRoot, EmptyMutation, EmptySubscription).unwrap(),
            ))
            .service(
                web::resource("/")
                    .guard(guard::Post())
                    .to(gql_handle_schema::<HelloQueryRoot, EmptyMutation, EmptySubscription>),
            ),
    )
    .await;

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"{ hello }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"hello": "Hello, world!"}})
            .to_string()
            .into_bytes()
    );
}

#[actix_rt::test]
async fn test_hello_header() {
    let srv = test::init_service(
        App::new()
            .app_data(Data::new(
                Schema::new(HelloQueryRoot, EmptyMutation, EmptySubscription).unwrap(),
            ))
            .service(
                web::resource("/")
                    .guard(guard::Post())
                    .to(gql_handle_schema_with_header::<HelloQueryRoot>),
            ),
    )
    .await;

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("Name", "Foo"))
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"{ hello }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"hello": "Hello, Foo!"}})
            .to_string()
            .into_bytes()
    );
}

#[actix_rt::test]
async fn test_count() {
    let srv = test::init_service(
        App::new()
            .app_data(Data::new(
                Schema::build(CountQueryRoot, CountMutation, EmptySubscription)
                    .data(Count::default())
                    .finish()
                    .unwrap(),
            ))
            .service(
                web::resource("/")
                    .guard(guard::Post())
                    .to(gql_handle_schema::<CountQueryRoot, CountMutation, EmptySubscription>),
            ),
    )
    .await;

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"{ count }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"count": 0}}).to_string().into_bytes()
    );

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"mutation{ addCount(count: 10) }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"addCount": 10}}).to_string().into_bytes(),
    );

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"mutation{ subtractCount(count: 2) }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"subtractCount": 8}})
            .to_string()
            .into_bytes()
    );

    let response = srv
        .call(
            test::TestRequest::with_uri("/")
                .method(Method::POST)
                .insert_header(("content-type", "application/json"))
                .set_payload(r#"{"query":"mutation{ subtractCount(count: 2) }"}"#)
                .to_request(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    let body = response.into_body();
    assert_eq!(
        actix_web::body::to_bytes(body).await.unwrap(),
        json!({"data": {"subtractCount": 6}})
            .to_string()
            .into_bytes()
    );
}

#[actix_rt::test]
async fn test_invalid_requests() {
    let srv = test::init_service(
        App::new()
            .app_data(Data::new(
                Schema::new(AddQueryRoot, EmptyMutation, EmptySubscription).unwrap(),
            ))
            .service(web::resource("/").to(gql_handle_schema::<
                AddQueryRoot,
                EmptyMutation,
                EmptySubscription,
            >)),
    )
    .await;
    let post = || test::TestRequest::post().insert_header(("content-type", "application/json"));
    for (request, status, message) in [
        (
            test::TestRequest::with_uri("/?variables=%7Bhunter2")
                .insert_header(("x-graphql-turbo-preflight", "1")),
            400,
            "Invalid request: the parameter `variables` is invalid: ",
        ),
        (
            test::TestRequest::with_uri("/?query=hunter2"),
            400,
            "This request could come from any web page.",
        ),
        (post().set_payload("{hunter2"), 400, "Invalid request: "),
        (
            post().set_payload(r#"[{"query":"{ hunter2 }"},"#),
            422,
            "Batch requests are not supported",
        ),
        (
            test::TestRequest::post().set_payload("{hunter2"),
            415,
            "The content type has to be ",
        ),
        (
            test::TestRequest::post()
                .insert_header(("content-type", "text/plain"))
                .set_payload("{hunter2"),
            415,
            "The content type has to be ",
        ),
        (
            test::TestRequest::put(),
            405,
            "GraphQL only supports GET and POST requests",
        ),
        (post().insert_header(("accept", "text/html")), 406, ""),
    ] {
        let response = srv.call(request.to_request()).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(
            response
                .headers()
                .get("allow")
                .map(|value| value.as_bytes()),
            (status == 405).then_some(&b"GET, POST"[..])
        );
        let body = actix_web::body::to_bytes(response.into_body()).await;
        let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
        assert!(
            body.starts_with(&format!(r#"{{"errors":[{{"message":"{message}"#)),
            "{body}"
        );
        assert!(!body.contains("hunter2"), "{body}");
    }
}

#[actix_rt::test]
async fn test_get_only_executes_queries() {
    let schema = Schema::build(CountQueryRoot, CountMutation, EmptySubscription)
        .data(Count::default())
        .finish()
        .unwrap();
    let srv = test::init_service(
        App::new().service(web::resource("/").to(graphql_turbo_actix_web::GraphQL::new(schema))),
    )
    .await;
    for accept in [
        "application/json",
        r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
    ] {
        for (query, status) in [
            ("%7Bcount%7D", 200),
            ("mutation%7BaddCount(count:10)%7D", 405),
        ] {
            let request = test::TestRequest::with_uri(&format!("/?query={query}"))
                .insert_header(("accept", accept))
                .insert_header(("x-graphql-turbo-preflight", "1"))
                .to_request();
            let response = srv.call(request).await.unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(
                response
                    .headers()
                    .get("allow")
                    .map(|value| value.as_bytes()),
                (status == 405).then_some(&b"POST"[..])
            );
            let body = actix_web::body::to_bytes(response.into_body()).await;
            let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
            if status == 200 {
                assert!(body.contains(r#"{"data":{"count":0}}"#), "{body}");
            } else {
                assert!(!body.contains("data"), "{body}");
            }
        }
    }
}

/// The status, the content type and the body follow the header `Accept`.
#[actix_rt::test]
async fn test_accept() {
    const NEW: &str = "application/graphql-response+json; charset=utf-8";
    const OLD: &str = "application/json; charset=utf-8";
    const SENT: &str = "application/json";

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, a: Option<i32>) -> i32 {
            a.unwrap_or(1)
        }

        async fn fails(&self) -> Result<Option<i32>> {
            Err("no".into())
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let srv = test::init_service(
        App::new().service(web::resource("/").to(graphql_turbo_actix_web::GraphQL::new(schema))),
    )
    .await;
    // The type of a response with data, and of an error.
    for (accept, data_type, error_type) in [
        (Some("application/graphql-response+json"), NEW, NEW),
        (
            Some("application/graphql-response+json, application/json;q=0.9"),
            NEW,
            NEW,
        ),
        (Some("application/json"), OLD, OLD),
        (Some("*/*"), OLD, NEW),
        (None, OLD, NEW),
    ] {
        for (method, sent, body, status, code) in [
            (Method::POST, SENT, r#"{"query":"{ value }"}"#, 200, None),
            (Method::POST, SENT, r#"{"query":"{ fails }"}"#, 200, None),
            (
                Method::POST,
                SENT,
                r#"{"query":"{"}"#,
                400,
                Some("GRAPHQL_PARSE_FAILED"),
            ),
            (
                Method::POST,
                SENT,
                r#"{"query":"{ no }"}"#,
                422,
                Some("GRAPHQL_VALIDATION_FAILED"),
            ),
            (
                Method::POST,
                SENT,
                r#"{"query":"query($a:Int!){ value(a:$a) }"}"#,
                422,
                Some("BAD_USER_INPUT"),
            ),
            (
                Method::POST,
                SENT,
                r#"{"query":"{ value }","operationName":"A"}"#,
                422,
                Some("OPERATION_RESOLUTION_FAILURE"),
            ),
            (Method::POST, SENT, "{", 400, Some("INVALID_JSON")),
            (Method::POST, SENT, "{}", 422, Some("BAD_REQUEST")),
            (Method::PUT, SENT, "{}", 405, Some("METHOD_NOT_ALLOWED")),
            (
                Method::POST,
                "text/plain",
                "{}",
                415,
                Some("UNSUPPORTED_MEDIA_TYPE"),
            ),
        ] {
            let mut request = test::TestRequest::default()
                .method(method)
                .insert_header(("content-type", sent))
                .set_payload(body);
            if let Some(accept) = accept {
                request = request.insert_header(("accept", accept));
            }
            let response = srv.call(request.to_request()).await.unwrap();
            assert_eq!(response.status(), status, "{accept:?} {body}");
            assert_eq!(
                response.headers().get("content-type").unwrap(),
                if code.is_none() {
                    data_type
                } else {
                    error_type
                }
            );
            let bytes = actix_web::body::to_bytes(response.into_body()).await;
            let read: serde_json::Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
            assert_eq!(read.get("data").is_some(), code.is_none(), "{read}");
            assert_eq!(
                read["errors"][0]["extensions"]["code"].as_str(),
                code,
                "{read}"
            );
        }
    }
}

/// The options for multipart requests are used where there are no others.
#[actix_rt::test]
async fn test_multipart_options() {
    async fn count(request: graphql_turbo_actix_web::GraphQLBatchRequest) -> String {
        request.into_inner().iter().count().to_string()
    }

    const BODY: &str = "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n{\"query\":\"{a}\"}\r\n\
        --b\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n{}\r\n--b--\r\n";
    let request = || {
        test::TestRequest::post()
            .insert_header(("content-type", "multipart/form-data; boundary=b"))
            .insert_header(("x-graphql-turbo-preflight", "1"))
            .set_payload(BODY)
            .to_request()
    };
    let limits = http::MultipartOptions::default().max_num_parts(1);

    let app = App::new().app_data(limits).route("/", web::to(count));
    let srv = test::init_service(app).await;
    let response = srv.call(request()).await.unwrap();
    assert_eq!(response.status(), 413);
    let body = actix_web::body::to_bytes(response.into_body()).await;
    let body: serde_json::Value = serde_json::from_slice(&body.unwrap()).unwrap();
    assert_eq!(
        body["errors"][0]["extensions"],
        json!({"code": "UPLOAD_LIMIT_EXCEEDED", "limit": 1})
    );

    let app = App::new()
        .app_data(limits)
        .app_data(http::RequestOptions::default())
        .route("/", web::to(count));
    let srv = test::init_service(app).await;
    assert_eq!(srv.call(request()).await.unwrap().status(), 200);
}

#[actix_rt::test]
async fn test_options() {
    async fn count(request: graphql_turbo_actix_web::GraphQLBatchRequest) -> String {
        request.into_inner().iter().count().to_string()
    }

    let options = http::RequestOptions::default()
        .max_batch_size(2)
        .only_preflight_headers(["x-own"]);
    let srv = test::init_service(App::new().app_data(options).route("/", web::to(count))).await;
    let post = |body: &'static str| {
        test::TestRequest::post()
            .insert_header(("content-type", "application/json"))
            .set_payload(body)
    };
    for (request, status) in [
        (post(r#"[{"query":"{a}"},{"query":"{a}"}]"#), 200),
        (
            post(r#"[{"query":"{a}"},{"query":"{a}"},{"query":"{a}"}]"#),
            422,
        ),
        (post("[]"), 422),
        (
            test::TestRequest::with_uri("/?query=%7Ba%7D").insert_header(("x-own", "1")),
            200,
        ),
        (test::TestRequest::get().insert_header(("x-own", "")), 400),
        (
            test::TestRequest::get().insert_header(("x-graphql-turbo-preflight", "1")),
            400,
        ),
    ] {
        let response = srv.call(request.to_request()).await.unwrap();
        assert_eq!(response.status(), status);
    }
}

struct Asks;

#[graphql_turbo::Object]
impl Asks {
    async fn user(&self, ctx: &graphql_turbo::Context<'_>) -> Option<String> {
        ctx.data_opt::<String>().cloned()
    }
}

#[actix_rt::test]
async fn each_request_has_data_of_the_http_request() {
    let schema = Schema::new(Asks, EmptyMutation, EmptySubscription).unwrap();
    let handler = graphql_turbo_actix_web::GraphQL::new(schema).request_data(|request, data| {
        if let Some(user) = request.headers().get("x-user") {
            data.insert(user.to_str().unwrap().to_owned());
        }
    });
    let app = App::new().service(web::resource("/").to(handler));
    let app = test::init_service(app).await;
    // Nothing stays for the next one.
    for (user, body) in [
        (Some("a"), r#"{"data":{"user":"a"}}"#),
        (None, r#"{"data":{"user":null}}"#),
    ] {
        let mut request = test::TestRequest::post()
            .insert_header(("content-type", "application/json"))
            .set_payload(r#"{"query":"{ user }"}"#);
        if let Some(user) = user {
            request = request.insert_header(("x-user", user));
        }
        let response = test::call_service(&app, request.to_request()).await;
        let response = test::read_body(response).await;
        assert_eq!(response, body.as_bytes());
    }
}

#[actix_rt::test]
async fn the_handler_takes_a_batch() {
    const BATCH: &str = r#"[{"query":"{ user }"},{"query":"{ user }"}]"#;
    let schema = Schema::new(Asks, EmptyMutation, EmptySubscription).unwrap();
    let handler = graphql_turbo_actix_web::GraphQL::new(schema).request_data(|request, data| {
        data.insert(request.path().to_owned());
    });
    let one = http::RequestOptions::default().max_batch_size(1);
    let none = http::RequestOptions::default().allow_batch(false);
    let app = App::new()
        .service(web::resource("/any").to(handler.clone()))
        .service(web::resource("/one").app_data(one).to(handler.clone()))
        .service(web::resource("/none").app_data(none).to(handler));
    let app = test::init_service(app).await;
    let mixed = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
    for (path, accept, status, body) in [
        (
            "/any",
            "application/json",
            200,
            r#"[{"data":{"user":"/any"}},{"data":{"user":"/any"}}]"#,
        ),
        ("/any", mixed, 422, "BATCH_NOT_SUPPORTED"),
        ("/one", "application/json", 422, "BATCH_TOO_LARGE"),
        ("/none", "application/json", 422, "BATCH_NOT_SUPPORTED"),
    ] {
        let request = test::TestRequest::with_uri(path)
            .method(actix_http::Method::POST)
            .insert_header(("content-type", "application/json"))
            .insert_header(("accept", accept))
            .set_payload(BATCH);
        let response = app.call(request.to_request()).await.unwrap();
        assert_eq!(response.status(), status, "{path} {accept}");
        let answer = test::read_body(response).await;
        let answer = std::str::from_utf8(&answer).unwrap();
        assert!(answer.contains(body), "{path} {accept}: {answer}");
    }
}

struct Sets;

#[Object]
impl Sets {
    async fn value(&self) -> i32 {
        1
    }

    #[graphql(cache_control(max_age = 60))]
    async fn cached(&self) -> i32 {
        1
    }

    async fn fails(&self) -> Result<Option<i32>> {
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

const MIXED: &str = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;

/// The values of the headers that `names` has, one list for each.
async fn headers_of<const N: usize>(
    request: test::TestRequest,
    names: [&str; N],
) -> (u16, [Vec<String>; N]) {
    let schema = Schema::new(Sets, EmptyMutation, EmptySubscription).unwrap();
    let handler = graphql_turbo_actix_web::GraphQL::new(schema);
    let app = App::new().service(web::resource("/").to(handler));
    let app = test::init_service(app).await;
    let response = app.call(request.to_request()).await.unwrap();
    let headers = names.map(|name| {
        let values = response.headers().get_all(name);
        values
            .map(|value| value.to_str().unwrap().to_string())
            .collect()
    });
    (response.status().as_u16(), headers)
}

#[actix_rt::test]
async fn parts_have_the_headers_of_the_json() {
    type Values = &'static [&'static str];
    let none: Values = &[];
    for (field, cache_control, vary, cookies) in [
        ("cached", &["max-age=60"][..], &["accept"][..], none),
        ("value", &["no-store"], &["accept"], none),
        ("fails", &["no-store"], &["accept"], none),
        ("shares%20fails", &["no-store"], &["accept"], none),
        (
            "sets",
            &["max-age=60"],
            &["x-tenant", "accept"],
            &["a=1", "b=2"],
        ),
    ] {
        let get = |accept: &str| {
            test::TestRequest::with_uri(&format!("/?query=%7B{field}%7D"))
                .insert_header(("accept", accept))
                .insert_header(("x-graphql-turbo-preflight", "1"))
        };
        for accept in ["application/json", MIXED] {
            let names = ["cache-control", "vary", "set-cookie"];
            let (status, headers) = headers_of(get(accept), names).await;
            assert_eq!(status, 200);
            assert_eq!(headers[0], cache_control, "{field} {accept}");
            assert_eq!(headers[1], vary, "{field} {accept}");
            assert_eq!(headers[2], cookies, "{field} {accept}");
        }
        let (_, headers) = headers_of(get(MIXED), ["content-type", "content-length"]).await;
        assert_eq!(headers[0], ["multipart/mixed; boundary=graphql"]);
        assert_eq!(headers[1], none);
    }
}

#[actix_rt::test]
async fn the_headers_accept_count_together() {
    const JSON: &str = "application/json; charset=utf-8";
    const RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
    const PARTS: &str = "multipart/mixed; boundary=graphql";
    let less = format!("{MIXED};q=0.1");
    let post = || {
        test::TestRequest::post()
            .insert_header(("content-type", "application/json"))
            .set_payload(r#"{"query":"{ value }"}"#)
    };
    for (accept, content_type) in [
        (["application/json", &less], JSON),
        ([&less, "application/json"], JSON),
        (["text/html", MIXED], PARTS),
        (["application/json;q=0.05", &less], PARTS),
        (["application/graphql-response+json", &less], RESPONSE),
        (["application/graphql-response+json;q=0", &less], PARTS),
    ] {
        let request = post()
            .append_header(("accept", accept[0]))
            .append_header(("accept", accept[1]));
        let (status, [found]) = headers_of(request, ["content-type"]).await;
        assert_eq!((status, found), (200, vec![content_type.to_string()]));
    }
    let request = post().insert_header(("accept", format!("{MIXED};q=0")));
    let (status, _) = headers_of(request, []).await;
    assert_eq!(status, 406);
}
