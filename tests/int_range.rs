// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `Int` is a signed integer of 32 bits, whatever the Rust type is, unless the
//! schema says that it is what the type is.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// The 64-bit scalar of an application.
#[derive(NewType, Clone, Copy, Default)]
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

const RANGE: &str =
    "expected type \"Int\": Only integers from -2147483648 to 2147483647 are accepted.";
const NOT_INT: &str = "expected type \"Int\": Only integers of up to 64 bits are accepted.";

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
        for n in ["1.0", "1e3", "-0.0", "2147483648.0", "99999999999999999999"] {
            let err = refused(format!("{{ {field}(n: {n}) }}")).await;
            assert_eq!(
                err.message,
                format!("Invalid value for argument \"n\", {NOT_INT}")
            );
        }
        let err = refused(format!("{{ {field}(n: \"1\") }}")).await;
        assert_eq!(
            err.message,
            "Invalid value for argument \"n\", expected type \"Int\""
        );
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

/// A default in an attribute has the type of the argument.
#[tokio::test]
async fn defaults_of_other_types() {
    type Plain = u64;

    #[derive(NewType, Default)]
    #[graphql(name)]
    struct Size(u64);

    #[derive(InputObject)]
    struct By {
        #[graphql(default = 3000000000)]
        long: Long,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(
            &self,
            #[graphql(default = 3000000000)] long: Long,
            #[graphql(default = 5)] small: Long,
            #[graphql(default = 18446744073709551615)] size: Size,
            #[graphql(default = 3000000000)] float: f64,
            #[graphql(default = 7)] plain: Plain,
            #[graphql(default = 200)] byte: Option<u8>,
            by: By,
        ) -> String {
            let by = by.long.0;
            let (long, small, size) = (long.0, small.0, size.0);
            format!("{long} {small} {size} {float} {plain} {byte:?} {by}")
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ value(by: {}) }").await;
    assert_eq!(response.errors, []);
    let expected = "3000000000 5 18446744073709551615 3000000000 7 Some(200) 3000000000";
    assert_eq!(response.data, value!({ "value": expected }));
    let sdl = schema.sdl();
    assert!(
        sdl.contains(
            "long: Long! = 3000000000, small: Long! = 5, size: Size! = 18446744073709551615"
        ),
        "{sdl}"
    );

    // It is still an `Int` where the type is.
    struct Beyond;

    #[Object]
    impl Beyond {
        async fn n(&self, #[graphql(default = 3000000000)] n: i64) -> String {
            n.to_string()
        }
    }

    assert_eq!(
        Schema::new(Beyond, EmptyMutation, EmptySubscription).err(),
        Some(SchemaError::InvalidDefault {
            at: "Beyond.n(n:)".into(),
            value: "3000000000".into(),
        })
    );
}

/// Fast mode does not look at the values of arguments, so the argument does.
#[tokio::test]
async fn in_fast_mode() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .validation_mode(ValidationMode::Fast)
        .finish()
        .unwrap();
    let long = Value::from(1_i64 << 40);
    for request in [
        Request::new("{ i64(n: 1099511627776) }"),
        Request::new("{ u64(n: 1099511627776) }"),
        Request::new("{ list(n: [[1099511627776]]) }"),
        Request::new("{ object(of: { n: 1099511627776 }) }"),
        with("query($v: Int!) { i64(n: $v) }", long.clone()),
        with("query($v: Long!) { i64(n: $v) }", long.clone()),
    ] {
        let response = schema.execute(request).await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
        assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    }
    let request = with("query($v: Long!) { long(n: $v) }", long);
    let response = schema.execute(request).await.into_result().unwrap();
    assert_eq!(response.data, value!({ "long": 1_i64 << 40 }));
}

/// All of these are refused with 32 bits, in the tests above.
#[tokio::test]
async fn with_64_bits() {
    const LIST: &str = "{ list(n: [[1], [2, 2147483648]]) }";
    const OBJECT: &str = "{ object(of: { n: -2147483649, list: [18446744073709551615] }) }";
    const SIGNED: &str = "query($v: Int!) { i64(n: $v) isize(n: $v) }";
    const UNSIGNED: &str = "query($v: Int!) { u64(n: $v) }";

    for validation_mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .validation_mode(validation_mode)
            .int_width(IntWidth::Bits64)
            .finish()
            .unwrap();
        for (request, expected) in [
            (
                "{ i64(n: 9223372036854775807) u64(n: 18446744073709551615) u32(n: 4294967295) isize(n: -9223372036854775808) }".into(),
                value!({
                    "i64": "9223372036854775807",
                    "u64": "18446744073709551615",
                    "u32": "4294967295",
                    "isize": "-9223372036854775808",
                }),
            ),
            (LIST.into(), value!({ "list": "[[1], [2, 2147483648]]" })),
            (
                OBJECT.into(),
                value!({ "object": "Some(-2147483649) Some([18446744073709551615]) None" }),
            ),
            (
                with(SIGNED, value!(i64::MIN)),
                value!({ "i64": "-9223372036854775808", "isize": "-9223372036854775808" }),
            ),
            (
                with(UNSIGNED, value!(u64::MAX)),
                value!({ "u64": "18446744073709551615" }),
            ),
            (
                with(
                    "query($v: Numbers!) { object(of: $v) }",
                    value!({ "n": 2147483648_i64, "list": [1, 2147483648_i64], "long": i64::MIN }),
                ),
                value!({
                    "object": "Some(2147483648) Some([1, 2147483648]) Some(-9223372036854775808)",
                }),
            ),
            (
                "query($v: Int! = 2147483648) { i64(n: $v) }".into(),
                value!({ "i64": "2147483648" }),
            ),
        ] {
            let request: Request = request;
            let response = schema.execute(request).await;
            assert_eq!(response.errors, []);
            assert_eq!(response.data, expected);
        }
        // What the Rust type does not hold, and what is no whole number.
        for request in [
            Request::new("{ i64(n: 9223372036854775808) }"),
            Request::new("{ u64(n: -1) }"),
            Request::new("{ i32(n: 2147483648) }"),
            Request::new("{ u32(n: 4294967296) }"),
            Request::new("{ list(n: [[9223372036854775808]]) }"),
            Request::new("{ i64(n: 1.0) }"),
            Request::new("{ i64(n: 1e3) }"),
            Request::new("{ i64(n: 99999999999999999999) }"),
            Request::new("{ i64(n: \"1\") }"),
            with(SIGNED, value!(1.0)),
            with(UNSIGNED, value!(-1)),
        ] {
            let query = request.query.clone();
            let response = schema.execute(request).await;
            assert_eq!(response.data, Value::Null, "{query}");
            assert!(!response.errors.is_empty(), "{query}");
            for err in &response.errors {
                assert_eq!(err.code, Some(ErrorCode::BadUserInput), "{query}");
            }
        }
    }
}

#[tokio::test]
async fn the_width_is_in_no_schema_document() {
    struct Edge;

    #[Object]
    impl Edge {
        async fn n(&self, #[graphql(default = 2147483648)] n: i64) -> i64 {
            n
        }
    }

    let build = |int_width| {
        Schema::build(Query, EmptyMutation, EmptySubscription)
            .int_width(int_width)
            .finish()
            .unwrap()
    };
    let schemas = [IntWidth::Bits32, IntWidth::Bits64].map(build);
    assert_eq!(schemas[0].sdl(), schemas[1].sdl());
    let query = "{ __type(name: \"Int\") { name kind description specifiedByURL } }";
    let response = schemas[1].execute(query).await.into_result().unwrap();
    assert_eq!(
        response.data,
        schemas[0].execute(query).await.into_result().unwrap().data
    );

    // A default of the schema may be as wide.
    let schema = Schema::build(Edge, EmptyMutation, EmptySubscription);
    assert_eq!(
        schema.int_width(IntWidth::Bits32).finish().err(),
        Some(SchemaError::InvalidDefault {
            at: "Edge.n(n:)".into(),
            value: "2147483648".into(),
        })
    );
    let schema = Schema::build(Edge, EmptyMutation, EmptySubscription);
    let schema = schema.int_width(IntWidth::Bits64).finish().unwrap();
    let response = schema.execute("{ n }").await.into_result().unwrap();
    assert_eq!(response.data, value!({ "n": 2147483648_i64 }));
    // A schema with 32 bits that is asked on the same thread still has these.
    let response = schemas[0].execute("{ i64(n: 2147483648) }").await;
    assert_eq!(response.errors.len(), 1);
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
            let args = ctx.args.values();
            let text = args
                .map(|value| value.as_value().to_string())
                .collect::<Vec<_>>()
                .join(" ");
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
    let queries = [
        Request::new("{ n(n: [-2147483649, 2147483648]) }"),
        Request::new("{ n(n: -2147483649, by: { n: 18446744073709551615 }) }"),
        with(
            "query($v: By) { n(by: $v) }",
            value!({ "n": 2147483648_i64 }),
        ),
        with("query($v: Int) { n(n: [$v]) }", value!(i64::MIN)),
        Request::new("query($v: Int = 2147483648) { n(n: [$v]) }"),
    ];
    let shown = [
        "[-2147483649, 2147483648]",
        "[-2147483649] {n: 18446744073709551615}",
        "{n: 2147483648}",
        "[-9223372036854775808]",
        "[2147483648]",
    ];
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let narrow = build(1).validation_mode(mode).finish().unwrap();
        let wide = build(1).validation_mode(mode).int_width(IntWidth::Bits64);
        let wide = wide.finish().unwrap();
        for (request, shown) in queries.iter().zip(shown) {
            let request = || Request::new(&request.query).variables(request.variables.clone());
            let response = narrow.execute(request()).await;
            assert!(!response.errors.is_empty(), "{shown}");
            assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
            let response = wide.execute(request()).await;
            assert_eq!(response.errors, []);
            assert_eq!(response.data, value!({ "n": shown }));
        }
    }
    let schema = build(2147483648).int_width(IntWidth::Bits64);
    let response = schema.finish().unwrap().execute("{ n(by: {}) }").await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "n": "{n: 2147483648}" })
    );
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
