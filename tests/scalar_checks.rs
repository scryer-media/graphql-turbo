// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A value that a scalar refuses is an error of the request, whether it is that of
//! a variable or written in the query, and nothing is executed.

#![cfg(feature = "resolvers")]

use std::sync::atomic::{AtomicUsize, Ordering};

use graphql_turbo::*;

static PARSED: AtomicUsize = AtomicUsize::new(0);

/// It says why it refuses a value, and only in `parse`.
struct Even(i32);

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => match number.as_i64() {
                Some(n) if n % 2 == 0 => Ok(Self(n as i32)),
                _ => Err(InputValueError::custom("it is odd").with_extension("off", 1)),
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

/// Its check is cheaper than `parse`, and accepts more.
struct Checked(String);

#[Scalar]
impl ScalarType for Checked {
    fn parse(value: Value) -> InputValueResult<Self> {
        PARSED.fetch_add(1, Ordering::Relaxed);
        match value {
            Value::String(text) if text == "field" => Err("refused by `parse`".into()),
            Value::String(text) => Ok(Self(text)),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::String(text) if text == "request" => Err("refused by `check`".into()),
            _ => Ok(()),
        }
    }

    fn to_value(&self) -> Value {
        Value::from(self.0.as_str())
    }
}

#[derive(NewType)]
#[graphql(name = "Moment")]
struct Moment(DateTime);

#[derive(InputObject)]
struct Range {
    from: Date,
    days: Vec<Option<Duration>>,
}

struct Query;

#[Object]
impl Query {
    async fn even(&self, n: Even) -> Option<i32> {
        Some(n.0)
    }

    async fn checked(&self, of: Checked) -> Option<String> {
        Some(of.0)
    }

    async fn at(&self, at: DateTime) -> Option<DateTime> {
        Some(at)
    }

    async fn moment(&self, at: Moment) -> Option<DateTime> {
        Some(at.0)
    }

    async fn range(&self, range: Range) -> Option<usize> {
        let _ = range.from;
        Some(range.days.len())
    }

    async fn key(&self, key: Uuid) -> Option<Uuid> {
        Some(key)
    }

    async fn long(&self, n: Long) -> Option<Long> {
        Some(n)
    }

    async fn bytes(&self, of: Bytes) -> Option<Bytes> {
        Some(of)
    }

    async fn map(&self, of: std::collections::HashMap<String, i32>) -> Option<usize> {
        Some(of.len())
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

/// The only error of a request that is not executed.
async fn refused(request: impl Into<Request>) -> ServerError {
    let response = schema().execute(request).await;
    let json = json::to_string(&response).unwrap();
    assert!(json.starts_with(r#"{"errors""#), "{json}");
    assert_eq!(response.errors.len(), 1);
    response.errors.into_iter().next().unwrap()
}

#[tokio::test]
async fn a_scalar_says_why() {
    let cases = [
        (
            "even",
            "n",
            "Even!",
            value!(3),
            "3",
            r#"expected type "Even": it is odd"#,
        ),
        (
            "even",
            "n",
            "Even!",
            value!("a"),
            r#""a""#,
            r#"expected type "Even""#,
        ),
        (
            "at",
            "at",
            "DateTime!",
            value!("2024-02-30T00:00:00Z"),
            r#""2024-02-30T00:00:00Z""#,
            r#"expected type "DateTime": no such day in the month in "2024-02-30T00:00:00Z", expected "#,
        ),
        (
            "at",
            "at",
            "DateTime!",
            value!(5),
            "5",
            r#"expected type "DateTime""#,
        ),
        (
            "moment",
            "at",
            "Moment!",
            value!("now"),
            r#""now""#,
            r#"expected type "Moment": "#,
        ),
        (
            "key",
            "key",
            "UUID!",
            value!("00"),
            r#""00""#,
            r#"expected type "UUID": "#,
        ),
        (
            "long",
            "n",
            "Long!",
            value!(1.5),
            "1.5",
            r#"expected type "Long": Only integers of up to 64 bits are accepted."#,
        ),
        (
            "bytes",
            "of",
            "Bytes!",
            value!("a*=="),
            r#""a*==""#,
            r#"expected type "Bytes": a character that is not of the alphabet"#,
        ),
        (
            "map",
            "of",
            "JSONObject!",
            value!([1]),
            "[1]",
            r#"expected type "JSONObject": not an object"#,
        ),
    ];
    for (field, argument, ty, value, literal, why) in cases {
        let query = format!("query($v: {ty}) {{ {field}({argument}: $v) }}");
        let variables = Variables::from_value(value!({ "v": value }));
        let err = refused(Request::new(&query).variables(variables)).await;
        let start = format!(r#"Invalid value for variable "v", {why}"#);
        assert!(err.message.starts_with(&start), "{}", err.message);
        assert_eq!(err.code, Some(ErrorCode::BadUserInput));
        assert_eq!(err.extensions().get("variable"), Some(&value!("v")));

        let query = format!("{{ {field}({argument}: {literal}) }}");
        let err = refused(query.as_str()).await;
        let start = format!(r#"Invalid value for argument "{argument}", {why}"#);
        assert!(err.message.starts_with(&start), "{}", err.message);
        assert_eq!(err.code, Some(ErrorCode::BadUserInput));

        let query = format!("query($v: {ty} = {literal}) {{ {field}({argument}: $v) }}");
        let err = refused(query.as_str()).await;
        assert!(err.message.contains(why), "{}", err.message);
    }
}

#[tokio::test]
async fn a_scalar_in_an_input_object_has_a_path() {
    let query = "query($v: Range!) { range(range: $v) }";
    let value = value!({ "v": { "from": "2024-02-29", "days": ["P1D", null, "P1Y"] } });
    let err = refused(Request::new(query).variables(Variables::from_value(value))).await;
    let start = r#"Invalid value for variable "v.days.2", expected type "Duration": "#;
    assert!(err.message.starts_with(start), "{}", err.message);
    assert_eq!(err.extensions().get("path"), Some(&value!(["days", 2])));
}

#[tokio::test]
async fn the_extensions_of_a_scalar_are_sent() {
    let variables = Variables::from_value(value!({ "v": 3 }));
    let query = "query($v: Even!) { even(n: $v) }";
    for request in [
        Request::new(query).variables(variables),
        Request::new("{ even(n: 3) }"),
    ] {
        let err = refused(request).await;
        assert_eq!(err.extensions().get("off"), Some(&value!(1)));
    }
}

#[tokio::test]
async fn a_check_stands_for_parse() {
    let query = r#"query($v: Checked!) { a: checked(of: $v) b: checked(of: "literal") }"#;
    let request =
        |text: &str| Request::new(query).variables(Variables::from_value(value!({ "v": text })));

    let err = refused(request("request")).await;
    assert_eq!(
        err.message,
        r#"Invalid value for variable "v", expected type "Checked": refused by `check`"#
    );
    assert_eq!(PARSED.load(Ordering::Relaxed), 0);

    let response = schema().execute(request("ok")).await;
    assert_eq!(response.data, value!({ "a": "ok", "b": "literal" }));
    assert_eq!(PARSED.load(Ordering::Relaxed), 2);

    // What only `parse` refuses is an error of the field.
    let response = schema().execute(request("field")).await;
    assert_eq!(response.data, value!({ "a": null, "b": "literal" }));
    assert_eq!(response.errors[0].path().len(), 1);
}

#[test]
fn a_default_is_checked() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, #[graphql(default_with = "Even(3)")] n: Even) -> i32 {
            n.0
        }
    }

    let err = Schema::new(Query, EmptyMutation, EmptySubscription).err();
    assert!(
        matches!(&err, Some(SchemaError::InvalidDefault { .. })),
        "{err:?}"
    );
}

/// The value of a scalar may be an object in the query, with variables in it.
#[tokio::test]
async fn variables_in_the_value_of_a_scalar() {
    let request = |variables| {
        Request::new("query ($n: Int) { map(of: { a: 1, b: $n }) }")
            .variables(Variables::from_value(variables))
    };
    let response = schema().execute(request(value!({ "n": 2 }))).await;
    assert_eq!(response.data, value!({ "map": 2 }));

    // Checked with the values of the variables.
    let err = refused(request(value!({ "n": null }))).await;
    assert_eq!(err.code, Some(ErrorCode::BadUserInput));

    // Without one, its key is left out, and the rest is up to the field.
    let response = schema().execute(request(value!({}))).await;
    assert_eq!(response.data, value!({ "map": 1 }));
    let query = "query ($n: Int) { map(of: { a: \"x\", b: $n }) }";
    let response = schema().execute(query).await;
    assert_eq!(response.data, value!({ "map": null }));
    assert_eq!(response.errors.len(), 1);
}

/// Says which of its functions read it.
struct Seen(&'static str, String);

#[Scalar]
impl ScalarType for Seen {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => Ok(Self("moved", text)),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => Ok(Self("lent", text.clone())),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn parse_long_ref(value: &Value) -> InputValueResult<Self> {
        Self::parse_ref(value)
    }

    fn to_value(&self) -> Value {
        Value::from(self.1.as_str())
    }
}

#[derive(NewType)]
#[graphql(name)]
struct Around(Seen);

#[derive(InputObject)]
struct Pair {
    first: Seen,
    rest: Vec<Around>,
}

#[derive(OneofObject)]
enum Either {
    Pair(Pair),
    Alone(Seen),
}

struct Readers;

#[Object]
impl Readers {
    async fn seen(&self, it: Seen) -> String {
        format!("{} {}", it.0, it.1)
    }

    async fn around(&self, it: Around) -> String {
        format!("{} {}", it.0.0, it.0.1)
    }

    async fn pair(&self, it: Pair) -> String {
        let rest = it.rest.iter().map(|it| format!(" {} {}", it.0.0, it.0.1));
        format!("{} {}{}", it.first.0, it.first.1, rest.collect::<String>())
    }

    async fn either(&self, it: Either) -> String {
        match it {
            Either::Pair(it) => format!("{} {}", it.first.0, it.first.1),
            Either::Alone(it) => format!("{} {}", it.0, it.1),
        }
    }
}

/// All arguments that name a variable read the same value, which stays with the
/// request. What is written in the query is handed over.
#[tokio::test]
async fn a_variable_is_lent_and_a_literal_is_moved() {
    let schema = Schema::new(Readers, EmptyMutation, EmptySubscription).unwrap();
    let request = Request::new(
        r#"query($text: Seen!, $around: Around!, $pair: Pair!, $either: Either!) {
            a: seen(it: $text) b: seen(it: $text) c: seen(it: "c")
            d: around(it: $around) e: around(it: "e")
            f: pair(it: $pair) g: pair(it: $pair)
            h: pair(it: { first: "h", rest: ["i", "j"] })
            k: either(it: $either) l: either(it: $either) m: either(it: { alone: "m" })
        }"#,
    )
    .variables(Variables::from_value(value!({
        "text": "a",
        "around": "d",
        "pair": { "first": "f", "rest": ["x", "y"] },
        "either": { "pair": { "first": "k", "rest": "z" } },
    })));
    let data = schema.execute(request).await.into_result().unwrap().data;
    assert_eq!(
        data,
        value!({
            "a": "lent a", "b": "lent a", "c": "moved c",
            "d": "lent d", "e": "moved e",
            "f": "lent f lent x lent y", "g": "lent f lent x lent y",
            "h": "moved h moved i moved j",
            "k": "lent k", "l": "lent k", "m": "moved m",
        })
    );
}

#[derive(NewType)]
#[graphql(name)]
struct Size(i64);

#[derive(NewType)]
struct Unnamed(i64);

#[derive(NewType)]
#[graphql(name)]
struct OfNamed(Size);

#[derive(NewType)]
#[graphql(name)]
struct OfUnnamed(Unnamed);

struct Sizes;

#[Object]
impl Sizes {
    async fn size(&self, it: Size) -> Size {
        it
    }

    async fn unnamed(&self, it: Unnamed) -> i64 {
        it.0
    }

    async fn of_named(&self, it: OfNamed) -> OfNamed {
        it
    }

    async fn of_unnamed(&self, it: OfUnnamed) -> OfUnnamed {
        it
    }
}

/// An integer in a scalar with a name of its own has 64 bits, and one without is an
/// `Int`, whichever way the value comes and whatever is in between.
#[tokio::test]
async fn a_name_makes_an_integer_long() {
    let schema = Schema::new(Sizes, EmptyMutation, EmptySubscription).unwrap();
    for (field, ty, is_long) in [
        ("size", "Size", true),
        ("unnamed", "Int", false),
        ("ofNamed", "OfNamed", true),
        ("ofUnnamed", "OfUnnamed", true),
    ] {
        for number in [7_i64, 5_000_000_000] {
            let literal = Request::new(format!("{{ it: {field}(it: {number}) }}"));
            let variable = Request::new(format!("query($it: {ty}!) {{ it: {field}(it: $it) }}"))
                .variables(Variables::from_value(value!({ "it": number })));
            for request in [literal, variable] {
                let response = schema.execute(request).await;
                if is_long || number == 7 {
                    assert_eq!(
                        response.into_result().unwrap().data,
                        value!({ "it": number })
                    );
                } else {
                    assert!(response.is_request_error(), "{field}: {number}");
                    assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
                }
            }
        }
    }
}

/// Only `parse_long` is written, and accepts more than `parse`.
struct Half(i64);

#[Scalar]
impl ScalarType for Half {
    fn parse(value: Value) -> InputValueResult<Self> {
        match Self::parse_long(value) {
            Ok(half) if half.0 < 100 => Ok(half),
            _ => Err("it is too large".into()),
        }
    }

    fn parse_long(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => number
                .as_i64()
                .map(Self)
                .ok_or_else(|| "it is no number".into()),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn check_long(value: &Value) -> Result<(), InputValueError<Self>> {
        Self::parse_long(value.clone()).map(drop)
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

#[derive(NewType)]
#[graphql(name = "Whole")]
struct Whole(Half);

#[tokio::test]
async fn a_named_scalar_is_read_alike_from_a_variable() {
    struct Query;

    #[Object]
    impl Query {
        async fn whole(&self, of: Whole) -> i32 {
            of.0.0 as i32
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let written = schema.execute("{ whole(of: 500) }").await;
    let variable = Request::new("query($of: Whole!) { whole(of: $of) }")
        .variables(Variables::from_value(value!({ "of": 500 })));
    let variable = schema.execute(variable).await;
    for response in [written, variable] {
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "whole": 500 })
        );
    }
}
