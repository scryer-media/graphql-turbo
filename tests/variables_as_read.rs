// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Variables that come as JSON stay as they were read, and the execution of a request reads
//! them from there.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    futures_util::{Stream, StreamExt, stream},
    http::{RequestOptions, WebSocketProtocols, WsMessage, receive_batch_body},
    *,
};

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Color {
    Red,
    Green,
}

#[derive(InputObject)]
struct Point {
    x: i32,
    y: f64,
}

#[derive(InputObject)]
struct Shape {
    name: String,
    color: Color,
    points: Vec<Point>,
    is_open: Option<bool>,
    #[graphql(default = 7)]
    weight: i64,
    tags: Vec<Vec<String>>,
    inner: Option<Box<Shape>>,
}

impl Shape {
    fn told(&self) -> String {
        let color = match self.color {
            Color::Red => "red",
            Color::Green => "green",
        };
        let points: Vec<_> = self
            .points
            .iter()
            .map(|point| format!("{}/{}", point.x, point.y))
            .collect();
        let inner = self.inner.as_ref().map(|inner| inner.told());
        format!(
            "{} {color} {} {:?} {} {:?} {inner:?}",
            self.name,
            points.join(" "),
            self.is_open,
            self.weight,
            self.tags
        )
    }
}

/// As deep as a variable is. One that is not in a list is read as a list of one.
#[derive(InputObject)]
struct Nest {
    id: Option<f64>,
    list: Option<Vec<Nest>>,
    last: Option<String>,
}

impl Nest {
    /// How deep it is, the ids from the outside in, and each `last`.
    fn told(&self) -> String {
        let (mut nest, mut levels, mut ids, mut last) = (self, 1, 0.0, String::new());
        loop {
            ids = ids * 2.0 % 1_000_003.0 + nest.id.unwrap_or(0.0);
            last += nest.last.as_deref().unwrap_or("-");
            match nest.list.as_deref() {
                Some([.., inner]) => nest = inner,
                Some([]) | None => return format!("{levels} {ids} {last}"),
            }
            levels += 1;
        }
    }
}

struct Query;

#[Object]
impl Query {
    async fn nest(&self, nest: Nest) -> String {
        nest.told()
    }

    async fn tell(&self, shape: Shape) -> String {
        shape.told()
    }

    async fn names(&self, colors: Vec<Color>, text: &str) -> String {
        format!("{} {text}", colors.len())
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn nest(&self, nest: Nest) -> impl Stream<Item = String> {
        stream::iter([nest.told()])
    }

    async fn tell(&self, shape: Shape) -> impl Stream<Item = String> {
        stream::iter([shape.told()])
    }
}

fn schema() -> Schema<Query, EmptyMutation, Subscription> {
    Schema::new(Query, EmptyMutation, Subscription).unwrap()
}

const QUERY: &str = "query($shape: Shape!, $colors: [Color!]!, $text: String!, $yes: Boolean!) { \
    tell(shape: $shape) names(colors: $colors, text: $text) @include(if: $yes) \
    no: names(colors: $colors, text: $text) @skip(if: $yes) }";

const SHAPE: &str = r#"{"name":"a\u0062","color":"GREEN","points":[{"x":1,"y":2},{"x":-3,"y":0.5}],"isOpen":true,"tags":[["p","q"],[]],"inner":{"name":"c","color":"RED","points":[],"weight":-1,"tags":[]}}"#;

const TOLD: &str =
    r#"ab green 1/2 -3/0.5 Some(true) 7 [["p", "q"], []] Some("c red  None -1 [] None")"#;

fn body() -> String {
    format!(
        r#"{{"query":"{QUERY}","variables":{{"shape":{SHAPE},"colors":["RED","GREEN","RED"],"text":"t","yes":true}}}}"#
    )
}

async fn received(body: &str) -> Result<BatchRequest, ParseRequestError> {
    receive_batch_body(
        Some("application/json"),
        body.as_bytes(),
        RequestOptions::default(),
    )
    .await
}

fn answer() -> Value {
    value!({ "tell": TOLD, "names": "3 t" })
}

#[tokio::test]
async fn no_map_is_made_to_execute_a_request() {
    let schema = schema();
    let made = Variables::maps_made();
    let request = received(&body()).await.unwrap().into_single().unwrap();
    let response = schema.execute(request).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(response.data, answer());
    // A document that is kept goes another way.
    let request = received(&body()).await.unwrap().into_single().unwrap();
    assert_eq!(schema.execute(request).await.data, answer());

    let batch = received(&format!("[{},{}]", body(), body())).await.unwrap();
    let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
        panic!("not a batch");
    };
    assert_eq!(responses.len(), 2);
    for response in responses {
        assert_eq!(response.data, answer());
    }
    assert_eq!(Variables::maps_made(), made);

    // What asks for the map makes it.
    let request = received(&body()).await.unwrap().into_single().unwrap();
    assert_eq!(request.variables.len(), 4);
    assert_eq!(Variables::maps_made(), made + 1);
}

/// The JSON of a `Nest` with so many levels, and what is told of it. Some of the levels have a
/// list around them, which is one more for JSON, so `levels` counts both.
fn nest(levels: usize) -> (String, String) {
    let (mut text, mut closes, mut told) = (String::new(), String::new(), 1);
    let (mut ids, mut last, mut left) = (0_u64, String::new(), levels - 1);
    while left > 0 {
        let id = (left % 3) as u64;
        ids = ids * 2 % 1_000_003 + id;
        last += "b";
        text += &format!(r#"{{"id":{id}.0,"last":"\u0062","list":"#);
        closes.insert(0, '}');
        if left % 5 == 0 && left > 1 {
            // With others before the one that counts.
            text += r#"[{"id":9},{"list":[]},"#;
            closes.insert(0, ']');
            left -= 1;
        }
        left -= 1;
        told += 1;
    }
    ids = ids * 2 % 1_000_003 + 1;
    text += r#"{"id":1}"#;
    (text + &closes, format!("{told} {ids} {last}-"))
}

/// However deep they are, and however many levels are around them.
#[tokio::test]
async fn no_map_is_made_for_deep_variables() {
    let schema = schema();
    let made = Variables::maps_made();
    let request = |levels: usize| {
        let (nest, told) = nest(levels);
        let query = "query($nest: Nest!) { nest(nest: $nest) }";
        let body = format!(r#"{{"query":"{query}","variables":{{"nest":{nest}}}}}"#);
        (body, value!({ "nest": told }))
    };
    // The request and the variables are two more, and the batch is one.
    let most = json::MAX_DEPTH - 2;
    for levels in [1, 5, 6, 20, 46, 47, most] {
        let (body, expected) = request(levels);
        let request = received(&body).await.unwrap().into_single().unwrap();
        let response = schema.execute(request).await;
        assert_eq!(response.errors, [], "{levels}");
        assert_eq!(response.data, expected, "{levels}");
    }
    for levels in [8, 20, json::MAX_DEPTH - 3] {
        let ((deep, told), (flat, other)) = (request(levels), request(1));
        let batch = received(&format!("[{flat},{deep},{flat}]")).await.unwrap();
        let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
            panic!("not a batch");
        };
        let data: Vec<_> = responses
            .into_iter()
            .map(|response| response.data)
            .collect();
        assert_eq!(data, [other.clone(), told, other], "{levels}");
    }
    let (body, _) = request(json::MAX_DEPTH - 1);
    assert!(received(&body).await.is_err());
    assert_eq!(Variables::maps_made(), made);
}

#[tokio::test]
async fn no_map_is_made_for_a_subscription_with_deep_variables() {
    let made = Variables::maps_made();
    for levels in [8, 20, json::MAX_DEPTH - 3] {
        let (nest, told) = nest(levels);
        let subscribe = format!(
            r#"{{"type":"subscribe","id":"1","payload":{{"query":"subscription($n: Nest!) {{ nest(nest: $n) }}","variables":{{"n":{nest}}}}}}}"#
        );
        let messages = [r#"{"type":"connection_init"}"#.to_owned(), subscribe];
        let messages = stream::iter(messages).chain(stream::pending());
        let mut socket = Socket::new(schema(), messages, WebSocketProtocols::GraphqlTransportWs);
        let data = value!({ "data": { "nest": told } });
        for expected in [
            value!({ "type": "connection_ack" }),
            value!({ "type": "next", "id": "1", "payload": data }),
            value!({ "type": "complete", "id": "1" }),
        ] {
            let Some(WsMessage::Text(text)) = socket.next().await else {
                panic!("no message");
            };
            assert_eq!(
                json::from_str::<Value>(&text).unwrap(),
                expected,
                "{levels}"
            );
        }
    }
    assert_eq!(Variables::maps_made(), made);
}

#[tokio::test]
async fn no_map_is_made_for_what_is_wrong_in_it() {
    let schema = schema();
    let made = Variables::maps_made();
    for (variables, expected) in [
        (
            r#"{"s":{"name":"a","color":"BLUE","points":[],"tags":[]}}"#,
            r#"Invalid value for variable "s.color", enumeration type "Color" does not contain the value "BLUE""#,
        ),
        (
            "{}",
            r#"Variable "$s" of the required type "Shape!" was not provided."#,
        ),
        (
            r#"{"s":null}"#,
            r#"Variable "$s" of the type "Shape!" must not be null."#,
        ),
    ] {
        let body = format!(
            r#"{{"query":"query($s: Shape!) {{ tell(shape: $s) }}","variables":{variables}}}"#
        );
        let request = received(&body).await.unwrap().into_single().unwrap();
        let response = schema.execute(request).await;
        assert_eq!(response.errors.len(), 1, "{variables}");
        assert_eq!(response.errors[0].message, expected);
    }
    assert_eq!(Variables::maps_made(), made);
}

#[tokio::test]
async fn no_map_is_made_for_a_subscription() {
    let made = Variables::maps_made();
    let subscribe = format!(
        r#"{{"type":"subscribe","id":"1","payload":{{"query":"subscription($s: Shape!) {{ tell(shape: $s) }}","variables":{{"s":{SHAPE}}}}}}}"#
    );
    let messages = [r#"{"type":"connection_init"}"#.to_owned(), subscribe];
    let messages = stream::iter(messages).chain(stream::pending());
    let mut socket = Socket::new(schema(), messages, WebSocketProtocols::GraphqlTransportWs);
    let mut next = async || match socket.next().await {
        Some(WsMessage::Text(text)) => json::from_str::<Value>(&text).unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(next().await, value!({ "type": "connection_ack" }));
    let data = value!({ "data": { "tell": TOLD } });
    assert_eq!(
        next().await,
        value!({ "type": "next", "id": "1", "payload": data })
    );
    assert_eq!(next().await, value!({ "type": "complete", "id": "1" }));
    assert_eq!(Variables::maps_made(), made);
}

/// What is read from the text of a body is what anything else is deserialized to.
#[tokio::test]
async fn a_body_is_read_as_a_request_is_deserialized() {
    // The requests as they are shown, or what is wrong.
    let read = |batch: BatchRequest| {
        let requests: Vec<_> = match batch {
            BatchRequest::Single(request) => vec![request],
            BatchRequest::Batch(requests) => requests,
        };
        let told = requests.iter().map(|request| {
            let Request { query, .. } = request;
            let name = request.operation_name.as_deref().unwrap_or("-");
            let extensions = json::to_string(&request.extensions).unwrap();
            format!("{query} {name} {} {extensions}", request.variables)
        });
        told.collect::<Vec<_>>().join("; ")
    };
    use json::ErrorKind::{NumberOutOfRange, Structure, Syntax};
    for (text, expected) in [
        (r#"{"query":"q"}"#, Ok("q - {} {}")),
        (
            r#"{"variables":{"a":[1,{"b":null}]},"operationName":"n","query":"q"}"#,
            Ok("q n {a: [1, {b: null}]} {}"),
        ),
        (
            r#"{"query":"q","variables":null,"operationName":null,"extensions":null}"#,
            Ok("q - {} {}"),
        ),
        (
            r#"{"extensions":{"x":1},"query":null}"#,
            Ok(r#" - {} {"x":1}"#),
        ),
        (r#"{"extensions":{"x":1}}"#, Ok(r#" - {} {"x":1}"#)),
        // Others are left out, however often they are there and whatever they are.
        (
            r#"{"other":1,"query":"q","other":[1e999],"Variables":3}"#,
            Ok("q - {} {}"),
        ),
        // The last one of a name counts in what the client chooses the names of.
        (
            r#"{"query":"q","variables":{"a":1,"b":{"c":1,"c":2},"a":3}}"#,
            Ok("q - {a: 3, b: {c: 2}} {}"),
        ),
        (
            r#"[{"query":"q","variables":{"a":1}},{"query":"r","variables":{"a":"\n"}}]"#,
            Ok(r#"q - {a: 1} {}; r - {a: "\n"} {}"#),
        ),
        ("{}", Err(Structure)),
        (r#"{"query":null}"#, Err(Structure)),
        (r#"{"variables":{"a":1}}"#, Err(Structure)),
        (r#"{"query":1}"#, Err(Structure)),
        (r#"{"query":"q","operationName":1}"#, Err(Structure)),
        (r#"{"query":"q","extensions":[]}"#, Err(Structure)),
        (r#"{"query":"q","variables":[]}"#, Err(Structure)),
        (r#"{"query":"q","variables":1}"#, Err(Structure)),
        (r#"{"query":"q","variables":"{}"}"#, Err(Structure)),
        (r#"{"query":"q","variables":true}"#, Err(Structure)),
        // None of ours may be there twice, also if it is null.
        (r#"{"query":"q","query":"q"}"#, Err(Structure)),
        (
            r#"{"query":"q","variables":null,"variables":{}}"#,
            Err(Structure),
        ),
        (
            r#"{"query":"q","operationName":null,"operationName":"n"}"#,
            Err(Structure),
        ),
        ("[]", Err(Structure)),
        ("null", Err(Structure)),
        (r#"[{"query":"q"},null]"#, Err(Structure)),
        (
            r#"{"query":"q","variables":{"a":1e999}}"#,
            Err(NumberOutOfRange),
        ),
        (r#"{"query":"q","variables":{"a":1,}}"#, Err(Syntax)),
        (r#"{"query":"q","variables":{"a":"\uD800"}}"#, Err(Syntax)),
    ] {
        let deserialized = json::from_str::<BatchRequest>(text);
        let received = received(text).await.map_err(|err| match err {
            ParseRequestError::InvalidRequest(err) | ParseRequestError::NotARequest(err) => {
                *err.downcast::<json::Error>().unwrap()
            }
            err => panic!("{text}: {err}"),
        });
        match expected {
            Ok(expected) => {
                assert_eq!(read(deserialized.unwrap()), expected, "{text}");
                assert_eq!(read(received.unwrap()), expected, "{text}");
            }
            Err(kind) => {
                let (deserialized, received) =
                    (deserialized.err().unwrap(), received.err().unwrap());
                assert_eq!(deserialized.kind(), kind, "{text}");
                assert_eq!(received.kind(), kind, "{text}");
                assert_eq!(received.to_string(), deserialized.to_string(), "{text}");
            }
        }
    }
}

/// Without variables a request is the same, whether they are empty, null or not there.
#[tokio::test]
async fn empty_and_null_variables_are_none() {
    for members in [
        "",
        r#","variables":{}"#,
        r#","variables":null"#,
        ",\"variables\"\n:\t{ \r\n}",
        ", \"variables\" : null ",
        r#","vari\u0061bles":{}"#,
        r#","variables":{},"extensions":{}"#,
    ] {
        let one = format!(r#"{{"query":"q","operationName":"n"{members}}}"#);
        for (text, requests) in [(format!("[{one},{one}]"), 2), (one, 1)] {
            let deserialized = json::from_str::<BatchRequest>(&text).unwrap();
            for batch in [received(&text).await.unwrap(), deserialized] {
                assert_eq!(batch.iter().count(), requests, "{text}");
                for request in batch.iter() {
                    assert_eq!(request.query, "q", "{text}");
                    assert_eq!(request.operation_name.as_deref(), Some("n"), "{text}");
                    assert_eq!(request.variables, Variables::default(), "{text}");
                    assert!(request.extensions.is_empty(), "{text}");
                }
            }
        }
    }
    // What only starts like that is read as what it is.
    for variables in ["nul", "nulls", "{", "{]", "{}}", "{},,", "{\u{c}}"] {
        let text = format!(r#"{{"query":"q","variables":{variables}}}"#);
        assert!(received(&text).await.is_err(), "{text}");
    }
}

/// More fields than are looked for one after the other.
#[derive(InputObject)]
struct Wide {
    a: Option<i32>,
    b: Option<i32>,
    c: Option<i32>,
    d: Option<i32>,
    e: Option<i32>,
    f: Option<i32>,
    g: Option<i32>,
    h: Option<i32>,
    i: Option<i32>,
    j: Option<i32>,
    k: Option<i32>,
    l: Option<i32>,
    m: Option<i32>,
    n: Option<i32>,
    o: Option<i32>,
    p: Option<i32>,
    q: Option<i32>,
    r: Option<i32>,
    #[graphql(default = 19)]
    s: i32,
}

/// What clients give in any order.
#[derive(InputObject)]
struct Item {
    id: i32,
    name: String,
    tags: Vec<String>,
    price: Option<f64>,
    #[graphql(default = true)]
    active: bool,
    last: Option<i32>,
}

struct Scalars;

#[Object]
impl Scalars {
    async fn items(&self, of: Vec<Item>) -> String {
        let item = |item: &Item| {
            format!(
                "{} {} {:?} {:?} {} {:?}",
                item.id, item.name, item.tags, item.price, item.active, item.last
            )
        };
        of.iter().map(item).collect::<Vec<_>>().join("; ")
    }

    async fn floats(&self, of: Vec<Option<f64>>) -> String {
        format!("{of:?}")
    }

    async fn ints(&self, of: Vec<i64>) -> String {
        format!("{of:?}")
    }

    async fn ids(&self, of: Vec<ID>) -> String {
        of.iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    async fn words(&self, of: Vec<String>, yes: Vec<bool>) -> String {
        format!("{of:?} {yes:?}")
    }

    async fn wide(&self, of: Wide) -> String {
        let all = [
            of.a, of.b, of.c, of.d, of.e, of.f, of.g, of.h, of.i, of.j, of.k, of.l, of.m, of.n,
            of.o, of.p, of.q, of.r,
        ];
        let given = all.iter().flatten().map(i32::to_string);
        format!(
            "{} {} {}",
            all.len(),
            given.collect::<Vec<_>>().join(" "),
            of.s
        )
    }
}

/// The field with these variables from a body, and with the same ones made as values.
async fn of_scalars(field: &str, types: &str, variables: &str) -> [Response; 2] {
    let schema = Schema::new(Scalars, EmptyMutation, EmptySubscription).unwrap();
    let query = format!("query({types}) {{ told: {field} }}");
    let body = format!(r#"{{"query":"{query}","variables":{variables}}}"#);
    let read = received(&body).await.unwrap().into_single().unwrap();
    let values = json::from_str::<Value>(variables).unwrap();
    let made = Request::new(query).variables(Variables::from_value(values));
    [schema.execute(read).await, schema.execute(made).await]
}

#[tokio::test]
async fn a_scalar_is_read_as_from_a_value() {
    for (field, types, variables, expected) in [
        (
            "floats(of: $v)",
            "$v: [Float]!",
            r#"{"v":[1,-0.0,-0,18446744073709551615,-9223372036854775808,1.5e3,null,0.1]}"#,
            "[Some(1.0), Some(0.0), Some(0.0), Some(1.8446744073709552e19), \
             Some(-9.223372036854776e18), Some(1500.0), None, Some(0.1)]",
        ),
        // One value stands for a list of one.
        (
            "floats(of: $v)",
            "$v: [Float]!",
            r#"{"v":2}"#,
            "[Some(2.0)]",
        ),
        (
            "ints(of: $v)",
            "$v: [Int!]!",
            r#"{"v":[1,-2147483648,2147483647,0.0]}"#,
            "[1, -2147483648, 2147483647, 0]",
        ),
        (
            "ids(of: $v)",
            "$v: [ID!]!",
            r#"{"v":["a\u0062",7,-9223372036854775808]}"#,
            "ab 7 -9223372036854775808",
        ),
        (
            "words(of: $v, yes: $yes)",
            "$v: [String!]!, $yes: [Boolean!]!",
            r#"{"v":["","é\n"],"yes":[true,false]}"#,
            r#"["", "é\n"] [true, false]"#,
        ),
        (
            "wide(of: $v)",
            "$v: Wide!",
            r#"{"v":{"r":18,"q":17,"p":16,"o":15,"n":14,"m":13,"l":12,"k":11,"j":10,"i":9,"h":8,"g":7,"f":6,"e":5,"d":null,"b":2,"a":1}}"#,
            "18 1 2 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19",
        ),
    ] {
        for response in of_scalars(field, types, variables).await {
            assert_eq!(response.errors, [], "{variables}");
            assert_eq!(response.data, value!({ "told": expected }), "{variables}");
        }
    }
}

/// Each field is looked for where it is if the fields are in the order of the type, and they
/// need not be.
#[tokio::test]
async fn the_fields_of_an_object_are_found_in_any_order() {
    for (object, expected) in [
        (
            r#"{"id":1,"name":"a","tags":["x"],"price":1.5,"active":false,"last":2}"#,
            r#"1 a ["x"] Some(1.5) false Some(2)"#,
        ),
        (
            r#"{"last":2,"active":false,"price":1.5,"tags":["x"],"name":"a","id":1}"#,
            r#"1 a ["x"] Some(1.5) false Some(2)"#,
        ),
        // The first one comes last, and the others in order.
        (
            r#"{"name":"a","tags":[],"price":1,"active":false,"last":2,"id":1}"#,
            "1 a [] Some(1.0) false Some(2)",
        ),
        // Two change places.
        (
            r#"{"id":1,"tags":[],"name":"a","price":1,"active":false,"last":2}"#,
            "1 a [] Some(1.0) false Some(2)",
        ),
        // Some are left out: one between others, those at the end, and with the rest in
        // another order.
        (
            r#"{"id":1,"name":"a","tags":[],"active":false,"last":2}"#,
            "1 a [] None false Some(2)",
        ),
        (r#"{"id":1,"name":"a","tags":[]}"#, "1 a [] None true None"),
        (
            r#"{"last":2,"tags":["x","y"],"id":1,"name":"a"}"#,
            r#"1 a ["x", "y"] None true Some(2)"#,
        ),
        (
            r#"{"id":1,"name":"a","tags":"x","price":null,"active":false,"last":null}"#,
            r#"1 a ["x"] None false None"#,
        ),
        // A name twice, which has the last value.
        (
            r#"{"id":1,"name":"a","id":3,"tags":[],"price":1,"price":null,"last":2}"#,
            "3 a [] None true Some(2)",
        ),
    ] {
        // Another one after it starts from the first field again.
        let variables = format!(r#"{{"v":[{object},{object}]}}"#);
        let expected = format!("{expected}; {expected}");
        for response in of_scalars("items(of: $v)", "$v: [Item!]!", &variables).await {
            assert_eq!(response.errors, [], "{object}");
            assert_eq!(response.data, value!({ "told": expected }), "{object}");
        }
    }
}

#[tokio::test]
async fn what_is_wrong_with_the_fields_of_an_object_is_found_in_any_order() {
    let missing = |name: &str, ty: &str| {
        format!(r#""v.1", field "{name}" of type "{ty}" is required but not provided"#)
    };
    for (object, expected) in [
        (r#"{"id":1,"tags":[],"last":2}"#, missing("name", "String!")),
        (r#"{"tags":[],"name":"a"}"#, missing("id", "Int!")),
        (
            r#"{"last":2,"active":true,"price":1,"name":"a","id":1}"#,
            missing("tags", "[String!]!"),
        ),
        // As many as the type has, and one of them is none of it.
        (
            r#"{"id":1,"nome":"a","tags":[],"price":1,"active":true,"last":2}"#,
            missing("name", "String!"),
        ),
        (
            r#"{"id":1,"name":"a","tags":[],"price":1,"other":true,"last":2}"#,
            r#""v.1", unknown field "other" of type "Item""#.to_owned(),
        ),
        (
            r#"{"other":1,"more":2,"name":"a","tags":[],"id":1}"#,
            r#""v.1", unknown field "other" of type "Item""#.to_owned(),
        ),
        (
            r#"{"id":1,"name":"a","tags":[],"price":1,"active":true,"last":2,"other":3}"#,
            r#""v.1", unknown field "other" of type "Item""#.to_owned(),
        ),
        // The first one that is wrong in the order in which they are given.
        (
            r#"{"price":"x","other":1,"id":"y"}"#,
            r#""v.1.price", expected type "Float""#.to_owned(),
        ),
        (
            r#"{"name":"a","id":null,"tags":[1]}"#,
            r#""v.1.id", expected type "Int""#.to_owned(),
        ),
        (
            r#"{"name":"a","tags":["x",1],"id":null}"#,
            r#""v.1.tags.1", expected type "String""#.to_owned(),
        ),
    ] {
        let right = r#"{"id":1,"name":"a","tags":[]}"#;
        let variables = format!(r#"{{"v":[{right},{object}]}}"#);
        for response in of_scalars("items(of: $v)", "$v: [Item!]!", &variables).await {
            let [error] = &response.errors[..] else {
                panic!("{object}: {:?}", response.errors);
            };
            assert!(error.message.contains(&expected), "{}", error.message);
        }
    }
}

#[tokio::test]
async fn a_wrong_scalar_is_refused_where_it_is() {
    for (field, types, variables, at) in [
        ("floats(of: $v)", "$v: [Float]!", r#"{"v":[1,null,"2"]}"#, 2),
        ("floats(of: $v)", "$v: [Float!]!", r#"{"v":[1,null,2]}"#, 1),
        (
            "ints(of: $v)",
            "$v: [Int!]!",
            r#"{"v":[1,2,2147483648]}"#,
            2,
        ),
        ("ints(of: $v)", "$v: [Int!]!", r#"{"v":[1.5]}"#, 0),
        ("ids(of: $v)", "$v: [ID!]!", r#"{"v":["a",1.5]}"#, 1),
        (
            "ids(of: $v)",
            "$v: [ID!]!",
            r#"{"v":[1,"b",9223372036854775808]}"#,
            2,
        ),
        (
            "words(of: $v, yes: [])",
            "$v: [String!]!",
            r#"{"v":["a","b",3]}"#,
            2,
        ),
        (
            "words(of: [], yes: $v)",
            "$v: [Boolean!]!",
            r#"{"v":[true,0]}"#,
            1,
        ),
    ] {
        let [read, made] = of_scalars(field, types, variables).await;
        let [error] = &read.errors[..] else {
            panic!("{variables}: {:?}", read.errors);
        };
        let wrong = format!("\"v.{at}\"");
        assert!(error.message.contains(&wrong), "{}", error.message);
        assert_eq!(read.errors, made.errors, "{variables}");
    }
}

/// What is too deep is found wherever it is in a body, and so is what only looks like it.
#[tokio::test]
async fn a_body_is_as_deep_as_its_deepest_value() {
    let lists = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    let most = json::MAX_DEPTH;
    let body = |deep: &str| format!(r#"{{"query":"{{ __typename }}",{deep}}}"#);
    for fits in [
        format!(r#""variables":{{"a":{}}}"#, lists(most - 2)),
        format!(r#""extensions":{{"a":{}}}"#, lists(most - 2)),
        format!(r#""other":{}"#, lists(most - 1)),
        // Each on its own is not too deep, in any order.
        format!(
            r#""extensions":{{"a":{0}}},"variables":{{"a":{0}}},"other":{0}"#,
            lists(100)
        ),
        format!(
            r#""variables":{{"a":{0}}},"extensions":{{"a":{0}}}"#,
            lists(100)
        ),
        // A bracket in a string is none.
        format!(r#""variables":{{"a":"{}"}}"#, "[{".repeat(200)),
        format!(r#""variables":{{"a":[{}1]}}"#, "[],".repeat(200)),
    ] {
        let body = body(&fits);
        assert!(received(&body).await.is_ok(), "{body}");
        let batch = received(&format!("[{body}]")).await;
        // The batch is one level more.
        let is_deepest = fits.contains(&lists(most - 2));
        assert_eq!(batch.is_err(), is_deepest, "{body}");
    }
    for deep in [
        format!(r#""variables":{{"a":{}}}"#, lists(most - 1)),
        format!(r#""variables":{{"a":{}}}"#, lists(250)),
        format!(r#""extensions":{{"a":{}}}"#, lists(most - 1)),
        format!(r#""extensions":{{"a":{}}}"#, lists(250)),
        format!(r#""other":{}"#, lists(most)),
        format!(r#""variables":{{"a":1}},"other":{}"#, lists(100_000)),
        format!(r#""other":{},"variables":{{"a":1}}"#, lists(most)),
        // What else is wrong comes after it.
        format!(r#""other":{},"query":1"#, lists(most)),
    ] {
        let body = body(&deep);
        for body in [body.clone(), format!("[{body}]"), format!("[1,{body}]")] {
            let Err(ParseRequestError::InvalidRequest(err)) = received(&body).await else {
                panic!("{body}");
            };
            let err = err.downcast_ref::<json::Error>().unwrap();
            assert_eq!(err.kind(), json::ErrorKind::TooDeep, "{body}");
        }
        // That a batch is refused is no matter then.
        let options = RequestOptions::default().allow_batch(false);
        let batch = format!("[{body}]");
        let refused = receive_batch_body(Some("application/json"), batch.as_bytes(), options).await;
        assert!(
            matches!(refused, Err(ParseRequestError::InvalidRequest(_))),
            "{body}"
        );
    }
}

/// A variable of an object with many is found by its name, and a name twice has the last
/// value.
#[tokio::test]
async fn many_variables_are_found_by_their_names() {
    let count = 200;
    let declared: String = (0..count).map(|n| format!("$v{n}: [Color!]! ")).collect();
    let fields: String = (0..count)
        .map(|n| format!("f{n}: names(colors: $v{n}, text: \\\"x\\\") "))
        .collect();
    let values: String = (0..count)
        .rev()
        .map(|n| format!(r#""v{n}":["RED"{}],"#, r#","GREEN""#.repeat(n % 7)))
        .collect();
    let body = format!(
        r#"{{"query":"query({declared}) {{ {fields} }}","variables":{{{values}"v3":[]}}}}"#
    );
    let request = received(&body).await.unwrap().into_single().unwrap();
    let response = schema().execute(request).await;
    assert_eq!(response.errors, []);
    let expected = (0..count).map(|n| {
        let len = if n == 3 { 0 } else { 1 + n % 7 };
        (Name::new(format!("f{n}")), Value::from(format!("{len} x")))
    });
    assert_eq!(response.data, Value::Object(expected.collect()));
}
