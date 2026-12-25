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
            .app_data(Data::new(Schema::new(
                AddQueryRoot,
                EmptyMutation,
                EmptySubscription,
            )))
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
            .app_data(Data::new(Schema::new(
                HelloQueryRoot,
                EmptyMutation,
                EmptySubscription,
            )))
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
            .app_data(Data::new(Schema::new(
                HelloQueryRoot,
                EmptyMutation,
                EmptySubscription,
            )))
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
                    .finish(),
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
            .app_data(Data::new(Schema::new(
                AddQueryRoot,
                EmptyMutation,
                EmptySubscription,
            )))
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
            400,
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
        assert!(body.starts_with(message), "{body}");
        assert!(!body.contains("hunter2"), "{body}");
    }
}

#[actix_rt::test]
async fn test_get_only_executes_queries() {
    let schema = Schema::build(CountQueryRoot, CountMutation, EmptySubscription)
        .data(Count::default())
        .finish();
    let srv = test::init_service(
        App::new().service(web::resource("/").to(graphql_turbo_actix_web::GraphQL::new(schema))),
    )
    .await;
    for accept in ["application/json", "multipart/mixed"] {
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

#[actix_rt::test]
async fn test_options() {
    async fn count(request: graphql_turbo_actix_web::GraphQLBatchRequest) -> String {
        request.into_inner().iter().count().to_string()
    }

    let options = http::RequestOptions::default()
        .max_batch_size(2)
        .preflight_headers(["x-own"]);
    let srv = test::init_service(App::new().app_data(options).route("/", web::to(count))).await;
    let post = |body: &'static str| {
        test::TestRequest::post()
            .insert_header(("content-type", "application/json"))
            .set_payload(body)
    };
    for (request, status) in [
        (post("[{},{}]"), 200),
        (post("[{},{},{}]"), 400),
        (post("[]"), 400),
        (test::TestRequest::get().insert_header(("x-own", "1")), 200),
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
