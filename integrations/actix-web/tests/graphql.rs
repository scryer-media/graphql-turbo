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

/// A handler can have options of its own, which come before those of the application.
#[actix_rt::test]
async fn options_of_the_handler_come_before_those_of_the_application() {
    let schema = Schema::new(Sets, EmptyMutation, EmptySubscription).unwrap();
    let limited = |max| http::RequestOptions::default().max_json_size(max);
    let handler = graphql_turbo_actix_web::GraphQL::new(schema);
    let own = handler.clone().options(limited(1000));
    let app = App::new()
        .app_data(limited(4))
        .route("/", web::to(handler))
        .route("/own", web::to(own));
    let srv = test::init_service(app).await;
    for (uri, status) in [("/", 413), ("/own", 200)] {
        let request = test::TestRequest::post()
            .uri(uri)
            .insert_header(("content-type", "application/json"))
            .set_payload(r#"{"query":"{ value }"}"#);
        let response = srv.call(request.to_request()).await.unwrap();
        assert_eq!(response.status(), status, "{uri}");
    }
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

    async fn sets(&self, ctx: &Context<'_>) -> i32 {
        ctx.append_http_header("set-cookie", "a=1");
        ctx.append_http_header("set-cookie", "b=2");
        1
    }
}

/// A header can come more than once, in the request and in the response.
#[actix_rt::test]
async fn headers_are_lists() {
    let schema = Schema::new(Sets, EmptyMutation, EmptySubscription).unwrap();
    let handler = graphql_turbo_actix_web::GraphQL::new(schema);
    let app = test::init_service(App::new().route("/", web::to(handler))).await;
    let mixed = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
    let request = test::TestRequest::with_uri("/?query=%7Bsets%7D")
        .append_header(("accept", "text/html"))
        .append_header(("accept", mixed))
        .insert_header(("x-graphql-turbo-preflight", "1"));
    let response = app.call(request.to_request()).await.unwrap();
    let headers = response.headers();
    let content_type = headers.get("content-type").unwrap();
    assert_eq!(content_type, "multipart/mixed; boundary=graphql");
    let cookies: Vec<_> = headers.get_all("set-cookie").collect();
    assert_eq!(cookies, ["a=1", "b=2"]);
}
