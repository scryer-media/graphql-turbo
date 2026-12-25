//! `Int` is a signed integer of 32 bits, whatever the Rust type is.

use graphql_turbo::*;

/// The 64-bit scalar of an application.
#[derive(NewType, Clone, Copy)]
#[graphql(name = "Long")]
struct Long(i64);

#[derive(InputObject)]
struct Numbers {
    n: Option<i64>,
    list: Option<Vec<u64>>,
    long: Option<Long>,
}

struct Query;

#[Object]
impl Query {
    async fn i64(&self, n: i64) -> String {
        n.to_string()
    }

    async fn u64(&self, n: u64) -> String {
        n.to_string()
    }

    async fn i32(&self, n: i32) -> String {
        n.to_string()
    }

    async fn u32(&self, n: u32) -> String {
        n.to_string()
    }

    async fn isize(&self, n: isize) -> String {
        n.to_string()
    }

    async fn list(&self, n: Vec<Vec<i64>>) -> String {
        format!("{n:?}")
    }

    async fn object(&self, of: Numbers) -> String {
        let long = of.long.map(|long| long.0);
        format!("{:?} {:?} {long:?}", of.n, of.list)
    }

    async fn long(&self, n: Long) -> Long {
        n
    }

    async fn float(&self, n: f64) -> f64 {
        n
    }
}

const RANGE: &str = "expected type \"Int\", which is from -2147483648 to 2147483647";
const NOT_INT: &str = "expected type \"Int\"";

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

async fn data(request: impl Into<Request>) -> Value {
    schema().execute(request).await.into_result().unwrap().data
}

/// The one error of a request that is refused.
async fn refused(request: impl Into<Request>) -> ServerError {
    let mut response = schema().execute(request).await;
    assert!(response.is_request_error());
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let err = response.errors.remove(0);
    assert_eq!(err.code, Some(ErrorCode::BadUserInput));
    err
}

fn with(query: &str, value: Value) -> Request {
    Request::new(query).variables(Variables::from_value(value!({ "v": value })))
}

#[tokio::test]
async fn the_edges() {
    for (field, n) in [
        ("i64", "2147483647"),
        ("i64", "-2147483648"),
        ("i32", "2147483647"),
        ("i32", "-2147483648"),
        ("isize", "-2147483648"),
        ("u32", "2147483647"),
        ("u64", "2147483647"),
        ("u64", "0"),
    ] {
        let expected = value!({ "n": n });
        assert_eq!(data(format!("{{ n: {field}(n: {n}) }}")).await, expected);
        let query = format!("query($v: Int!) {{ n: {field}(n: $v) }}");
        let n: i64 = n.parse().unwrap();
        assert_eq!(data(with(&query, value!(n))).await, expected);
        let query = format!("query($v: Int! = {n}) {{ n: {field}(n: $v) }}");
        assert_eq!(data(query).await, expected);
    }
}

#[tokio::test]
async fn outside_the_range() {
    for field in ["i64", "u64", "i32", "u32", "isize"] {
        for n in [2147483648_i64, -2147483649, 3000000000, i64::MAX, i64::MIN] {
            let err = refused(format!("{{ {field}(n: {n}) }}")).await;
            assert_eq!(
                err.message,
                format!("Invalid value for argument \"n\", {RANGE}")
            );
            let err = refused(with(
                &format!("query($v: Int!) {{ {field}(n: $v) }}"),
                value!(n),
            ))
            .await;
            assert_eq!(
                err.message,
                format!("Invalid value for variable \"v\", {RANGE}")
            );
        }
        for n in [
            "1.0",
            "1e3",
            "-0.0",
            "2147483648.0",
            "99999999999999999999",
            "\"1\"",
        ] {
            let err = refused(format!("{{ {field}(n: {n}) }}")).await;
            assert_eq!(
                err.message,
                format!("Invalid value for argument \"n\", {NOT_INT}")
            );
        }
        let err = refused(with(
            &format!("query($v: Int!) {{ {field}(n: $v) }}"),
            value!(1.0),
        ))
        .await;
        assert_eq!(
            err.message,
            format!("Invalid value for variable \"v\", {NOT_INT}")
        );
    }
    let err = refused(with("query($v: Int!) { u64(n: $v) }", value!(u64::MAX))).await;
    assert_eq!(
        err.message,
        format!("Invalid value for variable \"v\", {RANGE}")
    );
}

#[tokio::test]
async fn in_lists_and_input_objects() {
    let query = "{ list(n: [[2147483647], [-2147483648]]) }";
    assert_eq!(
        data(query).await,
        value!({ "list": "[[2147483647], [-2147483648]]" })
    );
    let query = "{ object(of: { n: -2147483648, list: [2147483647] }) }";
    assert_eq!(
        data(query).await,
        value!({ "object": "Some(-2147483648) Some([2147483647]) None" })
    );

    for (query, path) in [
        ("{ list(n: [[1], [2, 2147483648]]) }", "n.1.1"),
        ("{ list(n: -2147483649) }", "n"),
        ("{ object(of: { n: 2147483648 }) }", "of.n"),
        ("{ object(of: { list: [1, 2147483648] }) }", "of.list.1"),
    ] {
        assert_eq!(
            refused(query).await.message,
            format!("Invalid value for argument \"{path}\", {RANGE}")
        );
    }
    for (query, value, path) in [
        (
            "query($v: [[Int!]!]!) { list(n: $v) }",
            value!([[1], [2, 2147483648_i64]]),
            "v.1.1",
        ),
        (
            "query($v: Numbers!) { object(of: $v) }",
            value!({ "n": 2147483648_i64 }),
            "v.n",
        ),
        (
            "query($v: Numbers!) { object(of: $v) }",
            value!({ "list": [1, 2147483648_i64] }),
            "v.list.1",
        ),
        (
            "query($v: Int) { object(of: { n: $v }) }",
            value!(-2147483649_i64),
            "v",
        ),
    ] {
        assert_eq!(
            refused(with(query, value)).await.message,
            format!("Invalid value for variable \"{path}\", {RANGE}")
        );
    }
}

#[tokio::test]
async fn defaults() {
    // Of a variable.
    let response = schema()
        .execute("query($v: Int! = 2147483648) { i64(n: $v) }")
        .await;
    assert!(response.is_request_error());
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    assert!(
        response.errors[0].message.contains(RANGE),
        "{}",
        response.errors[0].message
    );

    // Of an argument and an input field.
    struct Edge;

    #[Object]
    impl Edge {
        async fn n(&self, #[graphql(default = 2147483647)] n: i64) -> String {
            n.to_string()
        }
    }

    struct Beyond;

    #[Object]
    impl Beyond {
        async fn n(&self, #[graphql(default_with = "2147483648_i64")] n: i64) -> String {
            n.to_string()
        }
    }

    #[derive(InputObject)]
    struct By {
        #[graphql(default_with = "2147483648_u32")]
        n: u32,
    }

    struct InObject;

    #[Object]
    impl InObject {
        async fn n(&self, by: By) -> String {
            by.n.to_string()
        }
    }

    let edge = Schema::new(Edge, EmptyMutation, EmptySubscription).unwrap();
    let response = edge.execute("{ n }").await.into_result().unwrap();
    assert_eq!(response.data, value!({ "n": "2147483647" }));
    let invalid = |at: &str| SchemaError::InvalidDefault {
        at: at.into(),
        value: "2147483648".into(),
    };
    assert_eq!(
        Schema::new(Beyond, EmptyMutation, EmptySubscription)
            .map(|_| ())
            .unwrap_err(),
        invalid("Beyond.n(n:)")
    );
    assert_eq!(
        Schema::new(InObject, EmptyMutation, EmptySubscription)
            .map(|_| ())
            .unwrap_err(),
        invalid("By.n")
    );
}

#[tokio::test]
async fn other_scalars() {
    let query = "{ long(n: 9223372036854775807) object(of: { long: -9223372036854775808 }) float(n: 3000000000) }";
    assert_eq!(
        data(query).await,
        value!({
            "long": i64::MAX,
            "object": "None None Some(-9223372036854775808)",
            "float": 3000000000.0,
        })
    );
    let request = with("query($v: Long!) { long(n: $v) }", value!(i64::MIN));
    assert_eq!(data(request).await, value!({ "long": i64::MIN }));
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn dynamic_schemas() {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, InputObject, InputValue, Object, Schema, SchemaBuilder, TypeRef,
    };

    let build = |default: i64| -> SchemaBuilder {
        let field = Field::new("n", TypeRef::named(TypeRef::STRING), |ctx| {
            let args = ctx.args.as_index_map().values();
            let text = args.map(ToString::to_string).collect::<Vec<_>>().join(" ");
            FieldFuture::from_value(Some(Value::from(text)))
        })
        .argument(InputValue::new("n", TypeRef::named_list(TypeRef::INT)))
        .argument(InputValue::new("by", TypeRef::named("By")));
        let by = InputObject::new("By")
            .field(InputValue::new("n", TypeRef::named(TypeRef::INT)).default_value(default));
        Schema::build("Query", None, None)
            .register(by)
            .register(Object::new("Query").field(field))
    };
    let schema = build(-2147483648).finish().unwrap();
    let response = schema.execute("{ n(n: [2147483647], by: {}) }").await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "n": "[2147483647] {n: -2147483648}" })
    );
    for (request, message) in [
        (
            Request::new("{ n(n: [1, 2147483648]) }"),
            format!("Invalid value for argument \"n.1\", {RANGE}"),
        ),
        (
            Request::new("{ n(by: { n: -2147483649 }) }"),
            format!("Invalid value for argument \"by.n\", {RANGE}"),
        ),
        (
            with(
                "query($v: By) { n(by: $v) }",
                value!({ "n": 2147483648_i64 }),
            ),
            format!("Invalid value for variable \"v.n\", {RANGE}"),
        ),
        (
            with("query($v: Int) { n(n: [$v]) }", value!(1.0)),
            format!("Invalid value for variable \"v\", {NOT_INT}"),
        ),
    ] {
        let response = schema.execute(request).await;
        assert!(response.is_request_error());
        assert_eq!(response.errors[0].message, message);
    }
    assert_eq!(
        build(2147483648).finish().map(|_| ()).unwrap_err(),
        SchemaError::InvalidDefault {
            at: "By.n".into(),
            value: "2147483648".into()
        }
    );
}
