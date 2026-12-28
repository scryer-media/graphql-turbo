// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Bodies that are compressed, too large or streamed.

use std::{
    cell::Cell,
    io::{Read, Write},
    pin::Pin,
    rc::Rc,
    time::Duration,
};

use actix_http::error::PayloadError;
use actix_web::{
    App, Error, HttpMessage,
    body::{BoxBody, MessageBody, to_bytes},
    dev::{Decompress, Payload, Service, ServiceRequest, ServiceResponse},
    middleware::{Compress, Next, from_fn},
    test, web,
    web::Bytes,
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, Object, Schema, Subscription,
    http::{MultipartOptions, RequestOptions},
};
use graphql_turbo_actix_web::GraphQL;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

struct Numbers;

#[Subscription]
impl Numbers {
    /// One number, and then nothing for ever.
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter([7]).chain(stream::pending())
    }

    /// A number and an error, and then it ends.
    async fn few(&self) -> impl Stream<Item = graphql_turbo::Result<i32>> {
        stream::iter([Ok(1), Err("no".into())])
    }
}

const LIMIT: usize = 64 * 1024;
const JSON: &str = "application/json";
const MULTIPART: &str = "multipart/form-data; boundary=b";

fn options() -> RequestOptions {
    RequestOptions::default()
        .max_json_size(LIMIT)
        .multipart(MultipartOptions::default().max_file_size(LIMIT))
}

fn handler() -> GraphQL {
    GraphQL::new(Schema::new(Query, EmptyMutation, Numbers).unwrap())
}

fn post(content_type: &str) -> test::TestRequest {
    test::TestRequest::post()
        .insert_header(("accept", "application/graphql-response+json"))
        .insert_header(("content-type", content_type))
        .insert_header(("x-graphql-turbo-preflight", "1"))
}

/// The status and the body.
async fn read(response: ServiceResponse<BoxBody>) -> (u16, String) {
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body()).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

/// The middleware of the book.
async fn decompress(
    mut request: ServiceRequest,
    next: Next<BoxBody>,
) -> Result<ServiceResponse<BoxBody>, Error> {
    let gzip = request
        .headers()
        .get("content-encoding")
        .is_some_and(|encoding| encoding == "gzip");
    if gzip {
        let body = request.take_payload();
        let body = Decompress::from_headers(body, request.headers()).limit(2 * LIMIT);
        request.set_payload(Payload::Stream {
            payload: Box::pin(body),
        });
        request.headers_mut().remove("content-encoding");
    }
    next.call(request).await
}

#[actix_rt::test]
async fn a_compressed_body_that_nothing_decodes_is_refused() {
    let service = test::init_service(App::new().service(web::resource("/").to(handler()))).await;
    for content_type in [JSON, MULTIPART] {
        for encoding in ["gzip", "br", "zstd", "deflate", "identity, gzip"] {
            let request = post(content_type)
                .insert_header(("content-encoding", encoding))
                .set_payload(gzip(br#"{"query":"{ value }"}"#));
            let response = service.call(request.to_request()).await.unwrap();
            assert_eq!(
                response.headers().get("accept-encoding").unwrap(),
                "identity"
            );
            assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
            let (status, body) = read(response).await;
            assert_eq!(status, 415, "{body}");
            assert!(
                body.contains(r#""code":"UNSUPPORTED_CONTENT_ENCODING""#),
                "{body}"
            );
        }
    }
    let request = post(JSON)
        .insert_header(("content-encoding", "identity"))
        .set_payload(r#"{"query":"{ value }"}"#);
    let response = service.call(request.to_request()).await.unwrap();
    assert_eq!(response.status(), 200);
}

#[actix_rt::test]
async fn a_middleware_can_decompress() {
    let app = App::new()
        .app_data(options())
        .wrap(from_fn(decompress))
        .service(web::resource("/").to(handler()));
    let service = test::init_service(app).await;
    let query = gzip(br#"{"query":"{ value }"}"#);
    let mut large = Vec::new();
    large.resize(16 * 1024 * 1024, b' ');
    let large = gzip(&large);
    assert!(large.len() < LIMIT / 2, "this is within any limit");
    // The checksum is wrong.
    let mut wrong = query.clone();
    wrong[query.len() - 6] ^= 1;
    for (body, status, expected) in [
        (query.clone(), 200, r#"{"data":{"value":1}}"#),
        (large, 413, r#""code":"PAYLOAD_TOO_LARGE""#),
        (wrong, 400, r#""code":"INVALID_BODY_ENCODING""#),
        (
            query[..query.len() - 10].to_vec(),
            400,
            r#""code":"INVALID_BODY_ENCODING""#,
        ),
    ] {
        let request = post(JSON)
            .insert_header(("content-encoding", "gzip"))
            .set_payload(body);
        let response = service.call(request.to_request()).await.unwrap();
        let (found, body) = read(response).await;
        assert_eq!(found, status, "{body}");
        assert!(body.contains(expected), "{body}");
    }
}

/// What a middleware leaves there, whatever its own limit is.
#[actix_rt::test]
async fn limits_count_what_a_body_inflates_to() {
    const PIECE: usize = 4096;
    const OPERATIONS: &str = "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n{\"query\":\"{ value }\"}\r\n";
    for (content_type, start) in [
        (JSON, String::new()),
        (
            MULTIPART,
            "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n".to_string(),
        ),
        (
            MULTIPART,
            format!(
                "{OPERATIONS}--b\r\nContent-Disposition: form-data; name=\"0\"; filename=\"a\"\r\n\r\n"
            ),
        ),
    ] {
        let read_ahead = Rc::new(Cell::new(0));
        let counted = read_ahead.clone();
        // It never ends.
        let spaces = stream::repeat_with(move || {
            counted.set(counted.get() + PIECE);
            Ok::<_, PayloadError>(Bytes::from_static(&[b' '; PIECE]))
        });
        let body = stream::iter([Ok(Bytes::from(start))]).chain(spaces);
        let app = App::new()
            .app_data(options())
            .wrap(from_fn({
                let body = Rc::new(Cell::new(Some(body)));
                move |mut request: ServiceRequest, next: Next<BoxBody>| {
                    let body = body.take().unwrap();
                    request.set_payload(Payload::Stream {
                        payload: Box::pin(body),
                    });
                    async move { next.call(request).await }
                }
            }))
            .service(web::resource("/").to(handler()));
        let service = test::init_service(app).await;
        let request = post(content_type).to_request();
        let (status, body) = read(service.call(request).await.unwrap()).await;
        assert_eq!(status, 413, "{body}");
        assert!(body.contains(r#""code":"PAYLOAD_TOO_LARGE""#), "{body}");
        assert!(body.contains(&format!(r#""limit":{LIMIT}"#)), "{body}");
        // Up to 16 pieces are read ahead.
        let read_ahead = read_ahead.get();
        assert!(
            (LIMIT..LIMIT + 32 * PIECE).contains(&read_ahead),
            "{read_ahead}"
        );
    }
}

#[actix_rt::test]
async fn compressing_does_not_hold_back_a_streamed_part() {
    let app = App::new()
        .wrap(Compress::default())
        .service(web::resource("/").to(handler()));
    let service = test::init_service(app).await;
    let request = post(JSON)
        .insert_header((
            "accept",
            r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
        ))
        .insert_header(("accept-encoding", "gzip"))
        .set_payload(r#"{"query":"subscription { numbers }"}"#);
    let response = service.call(request.to_request()).await.unwrap();
    let headers = response.headers();
    for (name, value) in [
        ("content-type", Some("multipart/mixed; boundary=graphql")),
        ("content-encoding", Some("gzip")),
        ("content-length", None),
        // The responses come after the headers.
        ("cache-control", Some("no-store")),
    ] {
        let found = headers.get(name).map(|value| value.to_str().unwrap());
        assert_eq!(found, value, "{name}");
    }
    let vary: Vec<_> = headers.get_all("vary").collect();
    assert_eq!(vary, ["accept", "accept-encoding"]);

    let mut body = Box::pin(response.into_body());
    let first = async {
        let mut sent = Vec::new();
        loop {
            let next = std::future::poll_fn(|cx| Pin::as_mut(&mut body).poll_next(cx)).await;
            sent.extend_from_slice(&next.unwrap().unwrap());
            let mut text = Vec::new();
            // It has no end yet.
            let _ = GzDecoder::new(&*sent).read_to_end(&mut text);
            if String::from_utf8_lossy(&text).contains(r#""numbers":7"#) {
                return;
            }
        }
    };
    // Less than the time after which the stream says that it is still there.
    tokio::time::timeout(Duration::from_secs(20), first)
        .await
        .unwrap();
}

#[actix_rt::test]
async fn refusals_say_whether_they_can_be_kept() {
    let service = test::init_service(App::new().service(web::resource("/").to(handler()))).await;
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
        let request = post(JSON).set_payload(body).to_request();
        let response = service.call(request).await.unwrap();
        assert_eq!(response.status(), status, "{body}");
        let value = response.headers().get("cache-control");
        assert_eq!(
            value.map(|value| value.to_str().unwrap()),
            cache_control,
            "{body}"
        );
    }
}

/// The core and this crate have to agree on what the body is.
#[actix_rt::test]
async fn a_content_type_that_is_no_text_is_not_json() {
    let app = App::new().route("/", web::post().to(handler()));
    let app = test::init_service(app).await;
    let content_type = "multipart/form-data; boundary=\"\u{e9}\"".as_bytes();
    let content_type = actix_web::http::header::HeaderValue::from_bytes(content_type).unwrap();
    let mut request = post(JSON)
        .set_payload(r#"{"query":"{ value }"}"#)
        .to_request();
    request
        .headers_mut()
        .insert(actix_web::http::header::CONTENT_TYPE, content_type);
    let (status, body) = read(test::call_service(&app, request).await).await;
    assert_eq!(status, 415, "{body}");
}

/// The parts are those of the protocol that the client asked for by its version.
#[actix_rt::test]
async fn each_part_has_its_response_as_the_payload() {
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
    let service = test::init_service(App::new().service(web::resource("/").to(handler()))).await;
    let post = post(JSON).set_payload(r#"{"query":"subscription { few }"}"#);
    let get = test::TestRequest::with_uri("/?query=%7B%20value%20%7D")
        .insert_header(("x-graphql-turbo-preflight", "1"));
    for (request, expected) in [(post, EVENTS), (get, ANSWER)] {
        let accept = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
        let request = request.insert_header(("accept", accept)).to_request();
        let response = service.call(request).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(test::read_body(response).await, expected);
    }
}

#[actix_rt::test]
async fn an_empty_parameter_is_as_good_as_none() {
    let service = test::init_service(App::new().service(web::resource("/").to(handler()))).await;
    for (parameters, status) in [
        ("&variables=&extensions=&operationName=", 200),
        ("&operationName=null", 422),
    ] {
        let request = test::TestRequest::with_uri(&format!("/?query=%7Bvalue%7D{parameters}"))
            .insert_header(("x-graphql-turbo-preflight", "1"));
        let response = service.call(request.to_request()).await.unwrap();
        assert_eq!(response.status(), status, "{parameters}");
    }
}
