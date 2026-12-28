// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Bodies that are compressed, too large or streamed.

use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, Response},
    routing::post,
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    EmptyMutation, LimitMode, Object, Schema, Subscription,
    http::{MultipartOptions, RequestOptions},
};
use graphql_turbo_axum::{GraphQL, GraphQLOptions, GraphQLRequest, GraphQLResponse};
use tower_service::Service;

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
const ACCEPT_NEW: &str = "application/graphql-response+json";

fn options() -> RequestOptions {
    RequestOptions::default()
        .max_json_size(LIMIT)
        .multipart(MultipartOptions::default().max_file_size(LIMIT))
}

async fn send(content_type: &str, encoding: Option<&str>, body: Body) -> Response<Body> {
    let mut request = Request::post("/")
        .header("accept", ACCEPT_NEW)
        .header("content-type", content_type)
        .header("x-graphql-turbo-preflight", "1");
    if let Some(encoding) = encoding {
        request = request.header("content-encoding", encoding);
    }
    let schema = Schema::new(Query, EmptyMutation, Numbers).unwrap();
    let mut service = GraphQL::new(schema).options(options());
    let response = service.call(request.body(body).unwrap()).await;
    response.unwrap()
}

/// The status and the body.
async fn read(response: Response<Body>) -> (u16, String) {
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

/// These are held to before there is a request that could have a mode.
#[tokio::test]
async fn the_limits_of_a_body_are_the_same_in_each_mode() {
    let values = "1,".repeat(99) + "1";
    let batch = r#"{"query":"{ value }"},"#.repeat(2) + r#"{"query":"{ value }"}"#;
    for mode in [LimitMode::Strict, LimitMode::SafeMax] {
        for (body, status, code) in [
            (" ".repeat(LIMIT + 1), 413, "PAYLOAD_TOO_LARGE"),
            (
                format!(r#"{{"query":"{{ value }}","variables":{{"n":[{values}]}}}}"#),
                413,
                "TOO_MANY_INPUT_VALUES",
            ),
            (format!("[{batch}]"), 422, "BATCH_TOO_LARGE"),
        ] {
            let schema = Schema::build(Query, EmptyMutation, Numbers).limit_mode(mode);
            let options = options().max_json_values(50).max_batch_size(2);
            let mut service = GraphQL::new(schema.finish().unwrap()).options(options);
            let request = Request::post("/")
                .header("accept", ACCEPT_NEW)
                .header("content-type", JSON);
            let response = service.call(request.body(Body::from(body)).unwrap()).await;
            let (sent, body) = read(response.unwrap()).await;
            assert_eq!(sent, status, "{mode:?}: {body}");
            assert!(body.contains(code), "{mode:?}: {body}");
        }
    }
}

/// What a layer that decompresses puts in place of the body: it decodes a piece
/// when one is asked for. `decoded` is how many bytes that were.
fn decompress(body: Vec<u8>, decoded: &Arc<AtomicUsize>) -> Body {
    let mut decoder = GzDecoder::new(std::io::Cursor::new(body));
    let decoded = decoded.clone();
    Body::from_stream(stream::iter(std::iter::from_fn(move || {
        let mut piece = vec![0; 4096];
        match decoder.read(&mut piece) {
            Ok(0) => None,
            Ok(len) => {
                decoded.fetch_add(len, Ordering::Relaxed);
                piece.truncate(len);
                Some(Ok(piece))
            }
            Err(err) => Some(Err(err)),
        }
    })))
}

const OPERATIONS: &str = "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n{\"query\":\"{ value }\"}\r\n";

#[tokio::test]
async fn limits_count_what_a_body_inflates_to() {
    for (content_type, start) in [
        (JSON, String::new()),
        (
            MULTIPART,
            "--b\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n".to_string(),
        ),
        (
            MULTIPART,
            format!("{OPERATIONS}--b\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n"),
        ),
        (
            MULTIPART,
            format!(
                "{OPERATIONS}--b\r\nContent-Disposition: form-data; name=\"0\"; filename=\"a\"\r\n\r\n"
            ),
        ),
    ] {
        let mut body = start.into_bytes();
        body.resize(16 * 1024 * 1024, b' ');
        let body = gzip(&body);
        assert!(body.len() < LIMIT / 2, "this is within any limit");

        let decoded = Arc::new(AtomicUsize::new(0));
        let response = send(content_type, None, decompress(body, &decoded)).await;
        let (status, body) = read(response).await;
        assert_eq!(status, 413, "{body}");
        assert!(body.contains(r#""code":"PAYLOAD_TOO_LARGE""#), "{body}");
        assert!(body.contains(&format!(r#""limit":{LIMIT}"#)), "{body}");
        let decoded = decoded.load(Ordering::Relaxed);
        assert!((LIMIT..LIMIT + 32 * 1024).contains(&decoded), "{decoded}");
    }
}

#[tokio::test]
async fn a_decompressed_body_is_read() {
    let decoded = Arc::new(AtomicUsize::new(0));
    let body = gzip(br#"{"query":"{ value }"}"#);
    let response = send(JSON, None, decompress(body.clone(), &decoded)).await;
    assert_eq!(
        read(response).await,
        (200, r#"{"data":{"value":1}}"#.into())
    );

    // It is cut short, and its checksum is wrong.
    let mut wrong = body.clone();
    wrong[body.len() - 6] ^= 1;
    for body in [body[..body.len() - 10].to_vec(), wrong] {
        let response = send(JSON, None, decompress(body, &decoded)).await;
        let (status, body) = read(response).await;
        assert_eq!(status, 400, "{body}");
        assert!(body.contains(r#""code":"INVALID_BODY_ENCODING""#), "{body}");
    }
}

/// The limit of a layer in front of the one that decompresses, which counts the
/// bytes that were sent.
#[tokio::test]
async fn the_limit_of_another_layer_is_told_apart() {
    let body = Body::new(http_body_util::Limited::new(
        Body::from(r#"{"query":"{ value }"}"#),
        8,
    ));
    let (status, body) = read(send(JSON, None, body).await).await;
    assert_eq!(status, 413, "{body}");
    assert!(body.contains(r#""code":"PAYLOAD_TOO_LARGE""#), "{body}");
    assert!(!body.contains("limit\""), "{body}");
}

#[tokio::test]
async fn a_compressed_body_that_nothing_decodes_is_refused() {
    for content_type in [JSON, MULTIPART] {
        for encoding in ["gzip", "br", "zstd", "deflate", "identity, gzip"] {
            let body = gzip(br#"{"query":"{ value }"}"#);
            let response = send(content_type, Some(encoding), body.into()).await;
            assert_eq!(response.headers()["accept-encoding"], "identity");
            assert_eq!(response.headers()["cache-control"], "no-store");
            let (status, body) = read(response).await;
            assert_eq!(status, 415, "{body}");
            assert!(
                body.contains(r#""code":"UNSUPPORTED_CONTENT_ENCODING""#),
                "{body}"
            );
        }
    }
    let body = Body::from(r#"{"query":"{ value }"}"#);
    let response = send(JSON, Some("identity"), body).await;
    assert_eq!(response.status(), 200);
}

/// A layer that compresses goes by the type, and must not find a length.
#[tokio::test]
async fn a_streamed_part_is_sent_when_it_is_there() {
    let request = Request::post("/")
        .header(
            "accept",
            r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
        )
        .header("content-type", JSON)
        .body(Body::from(r#"{"query":"subscription { numbers }"}"#))
        .unwrap();
    let mut service = GraphQL::new(Schema::new(Query, EmptyMutation, Numbers).unwrap());
    let response = service.call(request).await.unwrap();
    assert_eq!(
        response.headers()["content-type"],
        "multipart/mixed; boundary=graphql"
    );
    assert!(!response.headers().contains_key("content-length"));
    // The responses come after the headers.
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["vary"], "accept");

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

#[tokio::test]
async fn refusals_say_whether_they_can_be_kept() {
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
        let response = send(JSON, None, Body::from(body)).await;
        assert_eq!(response.status(), status, "{body}");
        let value = response.headers().get("cache-control");
        assert_eq!(
            value.map(|value| value.to_str().unwrap()),
            cache_control,
            "{body}"
        );
    }
}

type AppSchema = Schema<Query, EmptyMutation, Numbers>;

async fn handler(State(schema): State<AppSchema>, request: GraphQLRequest) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}

/// The layer needs no type, whatever is before it, and it is for a router too.
#[tokio::test]
async fn options_are_a_layer_after_others() {
    let schema: AppSchema = Schema::new(Query, EmptyMutation, Numbers).unwrap();
    let one_route: Router = Router::new().route(
        "/",
        post(handler)
            .with_state(schema.clone())
            .layer(DefaultBodyLimit::max(LIMIT))
            .layer(GraphQLOptions(options())),
    );
    let all_routes: Router = Router::new()
        .route("/", post(handler).with_state(schema))
        .layer(GraphQLOptions(options()));

    for mut app in [one_route, all_routes] {
        for (len, expected) in [(0, 200), (LIMIT, 413)] {
            let body = format!(r#"{{"query":"{{ value }}"{}}}"#, " ".repeat(len));
            let request = Request::post("/")
                .header("content-type", JSON)
                .body(Body::from(body))
                .unwrap();
            let response = Service::call(&mut app, request).await.unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}

/// The parts are those of the protocol that the client asked for by its version.
#[tokio::test]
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
    let post = Request::post("/")
        .header("content-type", JSON)
        .body(Body::from(r#"{"query":"subscription { few }"}"#));
    let get = Request::get("/?query=%7B%20value%20%7D")
        .header("x-graphql-turbo-preflight", "1")
        .body(Body::empty());
    for (request, expected) in [(post, EVENTS), (get, ANSWER)] {
        let mut request = request.unwrap();
        let accept = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
        request
            .headers_mut()
            .insert("accept", accept.parse().unwrap());
        let mut service = GraphQL::new(Schema::new(Query, EmptyMutation, Numbers).unwrap());
        let response = service.call(request).await.unwrap();
        assert_eq!(read(response).await, (200, expected.to_string()));
    }
}

#[tokio::test]
async fn an_empty_parameter_is_as_good_as_none() {
    for (parameters, status) in [
        ("&variables=&extensions=&operationName=", 200),
        ("&operationName=null", 422),
    ] {
        let request = Request::get(format!("/?query=%7Bvalue%7D{parameters}"))
            .header("x-graphql-turbo-preflight", "1")
            .body(Body::empty())
            .unwrap();
        let mut service = GraphQL::new(Schema::new(Query, EmptyMutation, Numbers).unwrap());
        let response = service.call(request).await.unwrap();
        assert_eq!(response.status(), status, "{parameters}");
    }
}
