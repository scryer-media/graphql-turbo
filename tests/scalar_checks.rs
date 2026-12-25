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
            r#"expected type "Long": Invalid number"#,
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
