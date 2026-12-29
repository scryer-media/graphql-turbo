// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! JSON from the bytes of a request to the text of its response, which must be
//! the same whichever library reads and writes it.

#![cfg(feature = "resolvers")]

#[cfg(feature = "multipart")]
use graphql_turbo::http::{MultipartOptions, receive_body};
use graphql_turbo::{
    futures_util::{FutureExt, Stream, StreamExt, stream},
    http::{
        ClientMessage, RequestOptions, WebSocket, WebSocketOptions, WebSocketProtocols,
        WsCloseCode, WsMessage, parse_query_string, receive_batch_body, receive_json,
    },
    *,
};

struct Query;

#[Object]
impl Query {
    async fn echo(&self, value: Json<Value>) -> Json<Value> {
        value
    }

    async fn text(&self, value: String) -> String {
        value
    }

    async fn fails(&self) -> Result<i32> {
        Err(Error::new("no \"such\"\nthing").extend_with(|_, e| {
            e.set("code", u64::MAX);
            e.set("ratio", Value::from_f64(2.5));
        }))
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn echo(&self, value: Json<Value>) -> impl Stream<Item = Json<Value>> {
        stream::iter([value])
    }
}

fn schema() -> Schema<Query, EmptyMutation, Subscription> {
    Schema::new(Query, EmptyMutation, Subscription).unwrap()
}

/// What a client gets for a body it sends.
async fn post(body: &str) -> String {
    let request = receive_batch_body(
        Some("application/json"),
        body.as_bytes(),
        RequestOptions::default(),
    )
    .await
    .unwrap();
    String::from_utf8(schema().execute_batch(request).await.to_json()).unwrap()
}

/// Numbers as they are sent, and as they come back.
const NUMBERS: &[(&str, &str)] = &[
    ("0", "0"),
    ("-1", "-1"),
    ("9223372036854775807", "9223372036854775807"),
    ("-9223372036854775808", "-9223372036854775808"),
    ("9223372036854775808", "9223372036854775808"),
    ("18446744073709551615", "18446744073709551615"),
    // Not every library keeps the sign.
    ("-0", "0.0"),
    ("-0.0", "0.0"),
    ("-0.5", "-0.5"),
    // Past the bounds of integers they are floats.
    ("18446744073709551616", "1.8446744073709552e+19"),
    ("-9223372036854775809", "-9.223372036854776e+18"),
    ("1.0", "1.0"),
    ("2.5", "2.5"),
    ("-9.885121999999999", "-9.885121999999999"),
    ("0.30000000000000004", "0.30000000000000004"),
    ("1.5e3", "1500.0"),
    ("1E-7", "1e-7"),
    ("1e300", "1e+300"),
    ("5e-324", "5e-324"),
];

#[test]
fn test_expected_numbers_are_those_of_serde_json() {
    // It keeps the sign of a negative zero.
    let known = NUMBERS.iter().filter(|(_, received)| *received != "0.0");
    for (sent, received) in known {
        let value: serde_json::Value = serde_json::from_str(sent).unwrap();
        assert_eq!(value.to_string(), *received, "{sent}");
    }
}

#[tokio::test]
pub async fn test_numbers_over_http() {
    for (sent, received) in NUMBERS {
        let body = format!(
            r#"{{"query":"query($v: JSON!) {{ echo(value: $v) }}","variables":{{"v":[{sent}]}}}}"#
        );
        let expected = format!(r#"{{"data":{{"echo":[{received}]}}}}"#);
        assert_eq!(post(&body).await, expected, "{sent}");
    }
}

#[tokio::test]
pub async fn test_strings_over_http() {
    let ascii: String = (0..0x80_u8).map(char::from).collect();
    for text in [
        String::new(),
        "\"\\/".to_string(),
        ascii.clone(),
        "ção 🇵🇹 \u{2028}\u{7f}\u{ffff}".to_string(),
        ascii.repeat(100),
        "long and clean ".repeat(1000),
    ] {
        let json = serde_json::to_string(&text).unwrap();
        let body = format!(
            r#"{{"query":"query($v: String!) {{ text(value: $v) }}","variables":{{"v":{json}}}}}"#
        );
        assert_eq!(
            post(&body).await,
            format!(r#"{{"data":{{"text":{json}}}}}"#)
        );
    }
    // Escapes that nothing has to be written with.
    let body = r#"{"query":"query($v: String!) { text(value: $v) }","variables":{"v":"\u0041\/\ud83d\ude00"}}"#;
    assert_eq!(post(body).await, r#"{"data":{"text":"A/😀"}}"#);
}

#[test]
fn test_escapes_at_every_place() {
    let check = |text: &str| {
        let expected = serde_json::to_string(text).unwrap();
        let response = Response::new(Value::from(text)).extension(text, Value::Null);
        assert_eq!(
            String::from_utf8(response.to_json()).unwrap(),
            format!(r#"{{"data":{expected},"extensions":{{{expected}:null}}}}"#)
        );
    };
    let escaped: Vec<char> = ('\0'..' ').chain(['"', '\\']).collect();
    for len in 0..70 {
        for at in 0..=len {
            let escaped = escaped[(len + at) % escaped.len()];
            check(&format!(
                "{}{escaped}{}",
                "a".repeat(at),
                "é".repeat(len - at)
            ));
        }
        check(&escaped.iter().cycle().take(len).collect::<String>());
    }
    for len in 1020..1030 {
        check(&format!("{}\n", "a".repeat(len)));
        check(&"\"".repeat(len));
    }
}

#[tokio::test]
pub async fn test_batch_keeps_its_order_and_that_of_the_fields() {
    let body = r#"[
        {"query":"{ z: text(value: \"1\") a: text(value: \"2\") m: echo(value: 3) }"},
        {"query":"query A { text(value: \"a\") } query B { text(value: \"b\") }","operationName":"B"},
        {"query":"{ fails }","extensions":{"any":[null,true]},"unknown":{"a":[{}]}}
    ]"#;
    assert_eq!(
        post(body).await,
        concat!(
            r#"[{"data":{"z":"1","a":"2","m":3}},"#,
            r#"{"data":{"text":"b"}},"#,
            r#"{"errors":[{"message":"no \"such\"\nthing","locations":[{"line":1,"column":3}],"#,
            r#""path":["fails"],"extensions":{"code":18446744073709551615,"ratio":2.5}}],"#,
            r#""data":null}]"#
        )
    );
}

/// An error and data that both have `raw` in them.
fn check_raw(raw: &Value) {
    let error = Error::new("raw")
        .extend_with(|_, e| e.set("raw", raw.clone()))
        .into_server_error(Pos { line: 1, column: 1 });
    let mut response = Response::from_errors(vec![error]);
    response.data = raw.clone();
    assert_eq!(
        String::from_utf8(response.to_json()).unwrap(),
        concat!(
            r#"{"errors":[{"message":"raw","locations":[{"line":1,"column":1}],"#,
            r#""extensions":{"raw":{ "b": 1.00 }}}],"data":{ "b": 1.00 }}"#
        )
    );
}

#[tokio::test]
pub async fn test_raw_json_is_written_as_it_is() {
    #[derive(serde::Serialize)]
    struct Outer {
        raw: Rendered,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn raw(&self) -> Json<Outer> {
            let raw = Rendered::from_json(r#"{ "b": 1.00 }"#).unwrap();
            Json(Outer { raw })
        }
    }

    check_raw(&Rendered::from_json(r#"{ "b": 1.00 }"#).unwrap().into());

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        String::from_utf8(schema.execute("{ raw }").await.to_json()).unwrap(),
        r#"{"data":{"raw":{"raw":{ "b": 1.00 }}}}"#
    );
}

#[cfg(feature = "raw_value")]
#[test]
fn test_raw_values_are_written_as_they_are() {
    let raw = serde_json::value::RawValue::from_string(r#"{ "b": 1.00 }"#.to_string()).unwrap();
    check_raw(&to_value(&raw).unwrap());
}

#[cfg(feature = "serde_json")]
#[tokio::test]
pub async fn test_serde_json_values_are_scalars() {
    struct Query;

    #[Object]
    impl Query {
        async fn echo(&self, value: serde_json::Value) -> serde_json::Value {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let request = Request::new("query($v: JSON!) { echo(value: $v) }").variables(
        Variables::from_json(serde_json::json!({"v": {"a": [1.5, -1, null, "x"]}})),
    );
    assert_eq!(
        String::from_utf8(schema.execute(request).await.to_json()).unwrap(),
        r#"{"data":{"echo":{"a":[1.5,-1,null,"x"]}}}"#
    );
}

/// The error for a body that has `hunter2` in it.
async fn rejected(body: &[u8]) -> ParseRequestError {
    let err = receive_json(body).await.unwrap_err();
    for text in [err.to_string(), format!("{err:?}")] {
        assert!(!text.contains("hunter2"), "{text}");
    }
    err
}

#[tokio::test]
pub async fn test_bad_bodies() {
    let deep = |field: &str| {
        let (open, close) = ("[".repeat(127), "]".repeat(127));
        format!(r#"{{"query":"hunter2","{field}":{open}{close}}}"#)
    };
    let (deep, deep_unknown) = (deep("variables"), deep("other"));
    for (body, expected) in [
        (&b""[..], "unexpected end of JSON at line 1 column 1"),
        (
            b"{\"query\":\"hunter2",
            "unexpected end of JSON at line 1 column 18",
        ),
        (
            b"{\"query\":\"{ a }\",\n\"hunter2\": hunter2}",
            "invalid JSON at line 2 column 12",
        ),
        (
            b"{\"query\":\"hunter2\"} hunter2",
            "invalid JSON at line 1 column 21",
        ),
        (
            b"{\"query\":\"hunter2\",}",
            "invalid JSON at line 1 column 20",
        ),
        (
            b"{\"query\":[\"hunter2\"]}",
            "JSON does not have the expected structure",
        ),
        (
            b"{\"query\":\"hunter2\xff\"}",
            "invalid JSON at line 1 column 18",
        ),
        (
            br#"{"query":"hunter2\ud800"}"#,
            "invalid JSON at line 1 column 24",
        ),
        (
            br#"{"query":"hunter2","variables":{"v":1e999}}"#,
            "JSON number is out of range at line 1 column 37",
        ),
        (
            br#"{"query":"hunter2","variables":{"v":01}}"#,
            "invalid JSON at line 1 column 38",
        ),
        (
            deep.as_bytes(),
            "JSON is nested too deep at line 1 column 158",
        ),
        (
            deep_unknown.as_bytes(),
            "JSON is nested too deep at line 1 column 154",
        ),
    ] {
        let (ParseRequestError::InvalidRequest(err) | ParseRequestError::NotARequest(err)) =
            rejected(body).await
        else {
            panic!("{}", String::from_utf8_lossy(body));
        };
        assert!(err.source().is_none());
        assert!(err.is::<json::Error>());
        assert_eq!(
            err.to_string(),
            expected,
            "{}",
            String::from_utf8_lossy(body)
        );
    }

    let ParseRequestError::InvalidRequest(err) = rejected(b"{\n\"hunter2\": hunter2}").await else {
        panic!("not an invalid request");
    };
    let err = err.downcast_ref::<json::Error>().unwrap();
    assert_eq!((err.line(), err.column()), (2, 12));
}

async fn receive(body: &str, options: RequestOptions) -> Result<BatchRequest, ParseRequestError> {
    receive_batch_body(Some("application/json"), body.as_bytes(), options).await
}

#[tokio::test]
pub async fn test_what_is_a_request() {
    async fn read(body: &str) -> Result<BatchRequest, json::ErrorKind> {
        receive(body, RequestOptions::default())
            .await
            .map_err(|err| match err {
                ParseRequestError::NotARequest(err) => {
                    err.downcast_ref::<json::Error>().unwrap().kind()
                }
                err => panic!("{err}"),
            })
    }

    for body in [
        // A list is a batch, never the fields of a request in their order.
        "[]",
        "[[]]",
        r#"["{ a }"]"#,
        r#"["{ a }", null, {}, {}]"#,
        r#"[["{ a }"]]"#,
        r#"[{"query":"{ a }"},[]]"#,
        "null",
        "1",
        r#""{ a }""#,
        "{}",
        r#"{"query":null}"#,
        r#"{"query":1}"#,
        r#"{"variables":{},"extensions":{}}"#,
        r#"[{"query":"{ a }"},{}]"#,
        r#"{"query":"{ a }","query":"{ b }"}"#,
        r#"{"operationName":null,"operationName":"A"}"#,
        r#"{"variables":{},"variables":{}}"#,
        r#"{"extensions":{},"extensions":{}}"#,
        r#"{"query":"{ a }","variables":[]}"#,
    ] {
        let kind = read(body).await.map(|_| ()).unwrap_err();
        assert_eq!(kind, json::ErrorKind::Structure, "{body}");
    }

    let BatchRequest::Single(request) = read(r#"{"extensions":{"a":1}}"#).await.unwrap() else {
        panic!("not a single request");
    };
    assert_eq!(request.query, "");
    assert_eq!(request.operation_name, None);
    assert!(request.variables.is_empty());
    assert_eq!(request.extensions["a"], value!(1));

    let body = r#" [{"other":[{"query":1}],"extensions":{"b":1},"variables":{"a":"\u00e4"},
        "operation_name":"B","operationName":"A","query":"{ \"a\" }"},
        {"query":"{ b }","operationName":null,"variables":null,"extensions":null,"other":2,"other":3}]"#;
    let BatchRequest::Batch(requests) = read(body).await.unwrap() else {
        panic!("not a batch");
    };
    let [first, second] = requests.as_slice() else {
        panic!("not two requests");
    };
    assert_eq!(first.query, "{ \"a\" }");
    assert_eq!(first.operation_name.as_deref(), Some("A"));
    assert_eq!(
        first.variables.clone().into_value(),
        value!({"a": "\u{e4}"})
    );
    assert_eq!(first.extensions["b"], value!(1));
    assert_eq!(second.query, "{ b }");
    assert_eq!(second.operation_name, None);
    assert!(second.variables.is_empty());
    assert!(second.extensions.is_empty());
}

/// A field that nothing reads must still be JSON, for either library. What
/// its strings and numbers stand for is not looked at.
#[tokio::test]
pub async fn test_unknown_fields_are_checked() {
    for (value, ok) in [
        (r#""\ud83d\ude00""#, true),
        (r#""\ud800""#, true),
        (r#""\udc00""#, true),
        (r#""\ud800\u0041""#, true),
        (r#""\u12g4""#, false),
        (r#""\x""#, false),
        ("1e400", true),
        ("-0.0e-7", true),
        ("01", false),
        ("1.", false),
        ("-", false),
        ("tru", false),
        ("[1,]", false),
        (r#"{"a" 1}"#, false),
        ("{1:2}", false),
        ("\"\u{1}\"", false),
        ("[[],{},[{}]]", true),
    ] {
        for body in [
            format!(r#"{{"query":"{{ a }}","other":{value}}}"#),
            format!(r#"{{"other":[{value},1],"query":"{{ a }}"}}"#),
        ] {
            assert_eq!(receive_json(body.as_bytes()).await.is_ok(), ok, "{body}");
        }
    }

    let ParseRequestError::InvalidRequest(err) =
        rejected(b"{\"query\":\"{ a }\",\"other\":\"\xf0\x9f\"}").await
    else {
        panic!("not an invalid request");
    };
    assert_eq!(err.to_string(), "invalid JSON at line 1 column 27");
}

#[tokio::test]
pub async fn test_json_that_is_no_request() {
    for body in [
        "[]",
        "[[]]",
        r#"[["{ a }"]]"#,
        "{}",
        r#"{"query":null}"#,
        r#"{"query":1}"#,
        r#"{"variables":{},"extensions":{}}"#,
        r#"[{"query":"{ a }"},{}]"#,
    ] {
        let ParseRequestError::NotARequest(err) =
            receive(body, RequestOptions::default()).await.unwrap_err()
        else {
            panic!("{body}");
        };
        let err = err.downcast_ref::<json::Error>().unwrap();
        assert_eq!(err.kind(), json::ErrorKind::Structure, "{body}");
        assert!(serde_json::from_str::<BatchRequest>(body).is_err());
    }
    assert!(serde_json::from_str::<Request>(r#"["{ a }"]"#).is_err());
}

#[tokio::test]
pub async fn test_batch_limits() {
    let options = RequestOptions::default;
    let batch = |n| format!("[{}]", vec![r#"{"query":"{a}"}"#; n].join(","));
    for (options, n) in [(options(), 1_000), (options().max_batch_size(2), 2)] {
        let BatchRequest::Batch(requests) = receive(&batch(n), options.clone()).await.unwrap()
        else {
            panic!("not a batch");
        };
        assert_eq!(requests.len(), n);
        assert!(matches!(
            receive(&batch(n + 1), options).await,
            Err(ParseRequestError::BatchTooLarge(max)) if max == n
        ));
    }

    // Nothing after the limit is read.
    for (options, body) in [
        (
            options().max_batch_size(1),
            r#"[{"query":"{a}"},{"query":"{a}"},hunter2"#,
        ),
        (options().allow_batch(false), "[hunter2"),
    ] {
        let err = receive(body, options).await.unwrap_err();
        assert!(
            matches!(
                err,
                ParseRequestError::BatchTooLarge(_) | ParseRequestError::UnsupportedBatch
            ),
            "{err}"
        );
    }
    assert!(
        receive(r#"{"query":"{a}"}"#, options().allow_batch(false))
            .await
            .is_ok()
    );
    assert!(matches!(
        rejected(b"[{},hunter2").await,
        ParseRequestError::UnsupportedBatch
    ));
}

#[tokio::test]
pub async fn test_values_limit() {
    let options = RequestOptions::default;
    // Two objects, the key and the value of each entry, and the list with its values.
    let body = |n| {
        let list = vec!["[]"; n].join(",");
        format!(r#"{{"query":"{{a}}","variables":{{"v":[{list}]}}}}"#)
    };
    assert!(receive(&body(240_000), options()).await.is_ok());
    let past = receive(&body(250_000), options()).await.unwrap_err();
    assert!(matches!(past, ParseRequestError::TooManyValues(250_000)));
    let refusal = http::RequestRefusal::from(past);
    let response = refusal.to_response().format(http::ResponseFormat::Json);
    assert_eq!(response.http_status(), 413);
    let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
    assert_eq!(
        json["errors"][0]["extensions"],
        serde_json::json!({ "code": "TOO_MANY_JSON_VALUES", "limit": 250_000 })
    );
    for (max, fits) in [(100, false), (10_000_000, true)] {
        let received = receive(&body(1_000_000), options().max_json_values(max)).await;
        assert_eq!(received.is_ok(), fits, "{max}");
    }
}

#[tokio::test]
pub async fn test_content_types() {
    for content_type in [None, Some("text/plain"), Some("x"), Some("multipart/mixed")] {
        let received = receive_batch_body(content_type, &b"{}"[..], RequestOptions::default());
        assert!(
            matches!(
                received.await,
                Err(ParseRequestError::UnsupportedContentType)
            ),
            "{content_type:?}"
        );
    }
}

#[tokio::test]
pub async fn test_get_requests_are_queries() {
    struct Mutation;

    #[Object]
    impl Mutation {
        async fn change(&self) -> i32 {
            panic!("this must not be executed")
        }
    }

    async fn check(executor: impl Executor) {
        const ALL: &str = "query=query%20Q%7B__typename%7Dmutation%20M%7Bchange%7D\
            subscription%20S%7Becho(value:1)%7D&operationName=";
        for (name, status) in [("Q", 200), ("M", 405), ("S", 405)] {
            let request =
                || parse_query_string(&format!("{ALL}{name}"), &RequestOptions::default()).unwrap();
            let streamed = executor.execute_stream(request(), None).next().await;
            for response in [executor.execute(request()).await, streamed.unwrap()] {
                assert_eq!(response.http_status(), status, "{name} {response:?}");
                assert_eq!(response.is_ok(), status == 200);
                assert_eq!(response.is_request_error(), status == 405);
                let allow = response.http_headers.get("allow");
                assert_eq!(allow.is_some_and(|allow| allow == "POST"), status == 405);
            }
        }
    }

    check(Schema::new(Query, Mutation, Subscription).unwrap()).await;
}

#[tokio::test]
pub async fn test_deep_variables() {
    // The body and its variables are two more.
    let deep = format!("{}{}", "[".repeat(125), "]".repeat(125));
    let body = format!(
        r#"{{"query":"query($v: JSON!) {{ echo(value: $v) }}","variables":{{"v":{deep}}}}}"#
    );
    assert_eq!(
        post(&body).await,
        format!(r#"{{"data":{{"echo":{deep}}}}}"#)
    );
}

#[cfg(feature = "multipart")]
async fn receive_multipart(operations: &str, map: &str) -> Result<Request, ParseRequestError> {
    let mut body = String::new();
    for (name, value) in [("operations", operations), ("map", map)] {
        body.push_str(&format!(
            "--part\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    body.push_str(concat!(
        "--part\r\nContent-Disposition: form-data; name=\"0\"; filename=\"a.txt\"\r\n\r\n",
        "hi\r\n--part--\r\n",
    ));
    receive_body(
        Some("multipart/form-data; boundary=part"),
        body.as_bytes(),
        RequestOptions::default(),
    )
    .await
}

#[cfg(feature = "multipart")]
#[tokio::test]
pub async fn test_multipart() {
    let operations = r#"{"query":"{ a }","variables":{"file":null,"n":2.5}}"#;
    let map = r#"{"0":["variables.file"]}"#;

    let request = receive_multipart(operations, map).await.unwrap();
    assert_eq!(request.uploads.len(), 1);
    assert_eq!(request.uploads[0].filename, "a.txt");
    assert_eq!(request.variables["n"], value!(2.5));

    let err = receive_multipart(operations, r#"{"0": hunter2}"#)
        .await
        .unwrap_err();
    assert!(matches!(err, ParseRequestError::InvalidFilesMap(_)));
    assert!(!format!("{err:?}").contains("hunter2"));

    let err = receive_multipart("{hunter2", map).await.unwrap_err();
    assert!(matches!(err, ParseRequestError::InvalidRequest(_)));
    assert!(!format!("{err:?}").contains("hunter2"));
}

#[cfg(feature = "multipart")]
#[tokio::test]
pub async fn test_multipart_inside_multipart() {
    let body = concat!(
        "--part\r\nContent-Disposition: form-data; name=\"operations\"\r\n",
        "Content-Type: multipart/form-data; boundary=part\r\n\r\n{}\r\n--part--\r\n",
    );
    let options = MultipartOptions::default()
        .max_file_size(usize::MAX)
        .max_num_files(2);
    let content_type = Some("multipart/form-data; boundary=part");
    let err = receive_body(
        content_type,
        body.as_bytes(),
        RequestOptions::default().multipart(options),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        err,
        ParseRequestError::InvalidMultipart(graphql_turbo::MultipartError::NestedRequest)
    ));
}

/// Everything a server answers to these messages, until it has nothing more to
/// say.
fn talk(protocol: WebSocketProtocols, messages: Vec<String>) -> Vec<WsMessage> {
    let messages = stream::iter(messages).chain(stream::pending());
    let options = WebSocketOptions::default().on_ping(|_, payload| async move { Ok(payload) });
    let mut socket = WebSocket::new(schema(), messages, protocol).options(&options);
    let mut answers = Vec::new();
    while let Some(Some(answer)) = socket.next().now_or_never() {
        answers.push(answer);
    }
    answers
}

#[test]
fn test_websocket_messages() {
    let sent: Vec<_> = NUMBERS.iter().map(|(sent, _)| *sent).collect();
    let received: Vec<_> = NUMBERS.iter().map(|(_, received)| *received).collect();
    let (sent, received) = (sent.join(","), received.join(","));

    for (protocol, start, kind) in [
        (WebSocketProtocols::GraphQLWS, "subscribe", "next"),
        (
            WebSocketProtocols::SubscriptionsTransportWS,
            "start",
            "data",
        ),
    ] {
        let answers = talk(
            protocol,
            vec![
                r#"{"type":"connection_init","payload":{"token":1.5}}"#.to_string(),
                format!(r#"{{"type":"ping","payload":[{sent},"\"\n"]}}"#),
                // The kind of a message may come last.
                format!(
                    r#"{{"id":"a\"1","payload":{{"query":"subscription($v: JSON!) {{ echo(value: $v) }}","variables":{{"v":[{sent}]}}}},"type":"{start}"}}"#
                ),
            ],
        );
        let expected = [
            r#"{"type":"connection_ack"}"#.to_string(),
            format!(r#"{{"type":"pong","payload":[{received},"\"\n"]}}"#),
            format!(
                r#"{{"type":"{kind}","id":"a\"1","payload":{{"data":{{"echo":[{received}]}}}}}}"#
            ),
            r#"{"type":"complete","id":"a\"1"}"#.to_string(),
        ];
        assert_eq!(answers, expected.map(WsMessage::Text));
    }
}

#[test]
fn test_bad_websocket_messages() {
    for message in [
        r#"{"type":"start","id":hunter2}"#,
        r#"{"type":"ping","payload":"hunter2"#,
        r#"{"type":"ping"} hunter2"#,
    ] {
        let answers = talk(WebSocketProtocols::GraphQLWS, vec![message.to_string()]);
        let [WsMessage::Close(WsCloseCode::InvalidMessage, reason)] = &answers[..] else {
            panic!("{answers:?}");
        };
        assert!(!reason.contains("hunter2"), "{reason}");
        // More does not fit in the frame that closes a connection.
        assert!(reason.len() <= 123, "{reason}");
    }

    let err = ClientMessage::from_bytes("{\n\"type\": }").err().unwrap();
    assert_eq!(err.to_string(), "invalid JSON at line 2 column 9");
}

#[test]
fn test_errors_do_not_quote_values() {
    let err = ClientMessage::from_bytes(r#"{"type":"hunter2"}"#)
        .err()
        .unwrap();
    assert!(!err.to_string().contains("hunter2"), "{err}");
    assert_eq!(err.kind(), json::ErrorKind::Structure);
}

#[test]
fn a_client_message_is_read_in_any_order() {
    let read = |text: &str| ClientMessage::from_bytes(text);
    let query = r#"{"query":"{ value }","variables":{"a":[1,18446744073709551615,0.5]}}"#;
    for ty in ["subscribe", "start"] {
        for text in [
            format!(r#"{{"id":"1","type":"{ty}","payload":{query}}}"#),
            format!(r#"{{"type":"{ty}","more":[{{"type":1}}],"payload":{query},"id":"1"}}"#),
            format!(r#"{{"payload":{query},"id":"1","type":"{ty}"}}"#),
        ] {
            let (id, payload) = match read(&text) {
                Ok(ClientMessage::Start { id, payload }) if ty == "start" => (id, payload),
                Ok(ClientMessage::Subscribe { id, payload }) if ty != "start" => (id, payload),
                _ => panic!("{text}"),
            };
            assert_eq!(id, "1");
            assert_eq!(payload.query, "{ value }");
            assert_eq!(
                payload.variables,
                Variables::from_value(value!({ "a": [1, (u64::MAX), 0.5] }))
            );
        }
    }

    let answer = |text: &str| match read(text) {
        Ok(ClientMessage::ConnectionInit { payload }) => ("init", payload),
        Ok(ClientMessage::Ping { payload }) => ("ping", payload),
        Ok(ClientMessage::Pong { payload }) => ("pong", payload),
        Ok(ClientMessage::ConnectionTerminate) => ("terminate", None),
        Ok(ClientMessage::Stop { id }) => ("stop", Some(id.into())),
        Ok(ClientMessage::Complete { id }) => ("complete", Some(id.into())),
        _ => ("refused", None),
    };
    for (text, expected) in [
        (r#"{"type":"connection_init"}"#, ("init", None)),
        (
            r#"{"type":"connection_init","payload":null}"#,
            ("init", None),
        ),
        (
            r#"{"payload":{"a":1},"type":"connection_init"}"#,
            ("init", Some(value!({ "a": 1 }))),
        ),
        (
            r#"{"type":"ping","payload":[true],"id":1}"#,
            ("ping", Some(value!([true]))),
        ),
        // Nothing reads the payload of these.
        (r#"{"type":"pong","payload":{}}"#, ("pong", None)),
        (r#"{"payload":{},"type":"pong"}"#, ("pong", None)),
        (
            r#"{"type":"pong","payload":1,"payload":1}"#,
            ("refused", None),
        ),
        (
            r#"{"type":"connection_terminate","payload":1}"#,
            ("terminate", None),
        ),
        (r#"{"type":"stop","id":"a"}"#, ("stop", Some(value!("a")))),
        (
            r#"{"id":"\u0062","type":"complete"}"#,
            ("complete", Some(value!("b"))),
        ),
        // There is no such message, or something is missing or not what it has to be.
        ("{}", ("refused", None)),
        ("[]", ("refused", None)),
        (r#"["ping",null]"#, ("refused", None)),
        (r#"{"type":null}"#, ("refused", None)),
        (r#"{"type":"Ping"}"#, ("refused", None)),
        (r#"{"type":"ping","type":"ping"}"#, ("refused", None)),
        (
            r#"{"type":"ping","payload":1,"payload":1}"#,
            ("refused", None),
        ),
        (r#"{"type":"stop","id":"a","id":"a"}"#, ("refused", None)),
        (r#"{"type":"stop"}"#, ("refused", None)),
        (r#"{"type":"stop","id":1}"#, ("refused", None)),
        (r#"{"type":"start","id":"a"}"#, ("refused", None)),
        (
            r#"{"type":"start","payload":{"query":"{a}"}}"#,
            ("refused", None),
        ),
        (
            r#"{"type":"start","id":"a","payload":null}"#,
            ("refused", None),
        ),
        (
            r#"{"id":"a","payload":{"query":1},"type":"start"}"#,
            ("refused", None),
        ),
        (
            r#"{"id":"a","payload":{},"type":"start"}"#,
            ("refused", None),
        ),
    ] {
        assert_eq!(answer(text), expected, "{text}");
    }
}

#[test]
fn what_the_payload_of_a_message_says_is_not_quoted() {
    for text in [
        r#"{"payload":{"query":["hunter2"]},"id":"a","type":"start"}"#,
        r#"{"payload":"hunter2","id":"a","type":"start"}"#,
        r#"{"type":"start","payload":"hunter2","id":"a"}"#,
        r#"{"type":"stop","id":["hunter2"]}"#,
    ] {
        let err = ClientMessage::from_bytes(text).err().unwrap();
        assert!(!err.to_string().contains("hunter2"), "{err}");
        assert_eq!(err.kind(), json::ErrorKind::Structure);
    }
}

#[test]
fn the_types_of_the_library_come_back_from_json() {
    let mut request = Request::new("query A { a }")
        .operation_name("A")
        .variables(Variables::from_value(value!({ "a": 1 })));
    request.extensions.insert("b".to_string(), value!([null]));
    let text = r#"{"query":"query A { a }","operationName":"A","variables":{"a":1},"extensions":{"b":[null]}}"#;
    assert_eq!(json::to_string(&request).unwrap(), text);
    assert_eq!(
        json::to_string(&json::from_slice::<Request>(text.as_bytes()).unwrap()).unwrap(),
        text
    );

    let text = r#"{"message":"m","locations":[{"line":1,"column":2}],"path":["a",3],"extensions":{"b":"c"}}"#;
    let error: ServerError = json::from_slice(text.as_bytes()).unwrap();
    assert_eq!(
        error.path(),
        [PathSegment::Field("a".to_string()), PathSegment::Index(3)]
    );
    assert_eq!(json::to_string(&error).unwrap(), text);
    for path in ["-1", "0.5", "null", "[]", "18446744073709551616"] {
        let text = format!(r#"{{"message":"m","path":[{path}]}}"#);
        assert!(
            json::from_slice::<ServerError>(text.as_bytes()).is_err(),
            "{path}"
        );
    }
    assert!(json::from_slice::<ServerError>(b"{\"path\":[]}").is_err());

    assert_eq!(
        json::to_string(&(ID::from("a"), Json([1]), Long(-1))).unwrap(),
        r#"["a",[1],-1]"#
    );
    let (id, list, long): (ID, Json<Vec<i32>>, Long) =
        json::from_slice(br#"["a",[1],-1]"#).unwrap();
    assert_eq!((&*id.0, list.0, long.0), ("a", vec![1], -1));
}

/// The name that `serde_json` gives to a number that it hands over as text.
#[tokio::test]
async fn no_key_makes_a_number_of_an_object() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let object = r#"{"$serde_json::private::Number":"12"}"#;
    for value in [object, "12", "1.5"] {
        let body = format!(
            r#"{{"query":"query($v: JSON!) {{ echo(value: $v) }}","variables":{{"v":[{value}]}}}}"#
        );
        let request: Request = json::from_slice(body.as_bytes()).unwrap();
        let response = schema.execute(request).await;
        assert_eq!(
            String::from_utf8(response.into_json_text()).unwrap(),
            format!(r#"{{"data":{{"echo":[{value}]}}}}"#)
        );
    }
}
