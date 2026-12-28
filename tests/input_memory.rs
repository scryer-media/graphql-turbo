// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the input values that a request reads take of memory. As many of them as
//! `limit_input_values` lets it read have to fit in 2 GiB, whatever they are.

#![cfg(feature = "resolvers")]

use graphql_turbo::{
    EmptyMutation, EmptySubscription, Json, Object, Request, Schema, Value, Variables, value,
};

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;

/// How many values are read here, and how often that is in the default limit.
const VALUES: usize = 200_000;
const TIMES: usize = 10_000_000 / VALUES;
const GIB: usize = 1 << 30;

/// Each of these fields reads the variable, and has the value until all of them do.
const FIELDS: usize = 100;

struct Query;

#[Object]
impl Query {
    async fn keep(&self, of: Json<Value>) -> bool {
        tokio::task::yield_now().await;
        of.0 != Value::Null
    }
}

/// `count` items, each in this many lists.
fn lists(count: usize, levels: usize) -> Value {
    let item = (0..levels).fold(value!(1), |item, _| Value::List(vec![item]));
    Value::List(vec![item; count])
}

/// Lists of values with what each of them counts.
fn shapes() -> Vec<(&'static str, Value)> {
    let all = |weight: usize, item: Value| Value::List(vec![item; VALUES / FIELDS / weight]);
    vec![
        ("numbers", all(1, value!(1))),
        ("empty lists", all(1, value!([]))),
        ("lists of one", all(2, value!([1]))),
        ("lists of five", all(6, value!([1, 1, 1, 1, 1]))),
        ("100 lists in each other", lists(VALUES / FIELDS / 101, 100)),
        ("empty objects", all(1, value!({}))),
        ("objects of one", all(3, value!({ "a": 1 }))),
        (
            "objects of five",
            all(11, value!({ "a": 1, "b": 1, "c": 1, "d": 1, "e": 1 })),
        ),
        ("texts", all(1, Value::from("a".repeat(63)))),
    ]
}

/// A query with all fields, of a variable of this type.
fn query(ty: &str) -> String {
    let fields: String = (0..FIELDS)
        .map(|at| format!("a{at}: keep(of: $v) "))
        .collect();
    format!("query($v: {ty}) {{ {fields} }}")
}

#[track_caller]
fn assert_fits(shape: &str, peak: i64) {
    let peak = usize::try_from(peak).unwrap();
    assert!(
        peak * TIMES < 2 * GIB,
        "{shape}: {} bytes for each value",
        peak / VALUES
    );
}

#[tokio::test]
async fn values_that_are_kept() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = query("JSON!");
    for (shape, value) in shapes() {
        let variables = Variables::from_value(value!({ "v": value }));
        let request = Request::new(query.clone()).variables(variables);
        let start = counting::Start::now();
        let response = schema.execute(request).await;
        let peak = start.cost().peak;
        assert_eq!(response.errors, [], "{shape}");
        assert_fits(shape, peak);
    }
}

/// The values that a request has itself, which its size limits.
#[cfg(any(feature = "serde_json", feature = "sonic-rs"))]
#[test]
fn values_that_are_read_from_json() {
    use graphql_turbo::json;

    for (shape, value) in shapes() {
        let all = Value::List(vec![value; FIELDS]);
        let request = value!({ "query": "{ a }", "variables": { "v": all } });
        let text = json::to_string(&request).unwrap();
        let start = counting::Start::now();
        let request: Request = json::from_str(&text).unwrap();
        let peak = start.cost().peak;
        assert_eq!(request.variables.len(), 1);
        assert_fits(shape, peak);
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn defaults_of_a_dynamic_schema() {
    use graphql_turbo::dynamic::{
        self, Field, FieldFuture, InputObject, InputValue, Object, TypeRef,
    };

    // Each has an object in it, and counts three with that and its number.
    let outer = InputObject::new("Outer")
        .field(InputValue::new("inner", TypeRef::named("Inner")).default_value(value!({})));
    let inner = InputObject::new("Inner")
        .field(InputValue::new("size", TypeRef::named(TypeRef::INT)).default_value(1));
    let keep = Field::new("keep", TypeRef::named(TypeRef::BOOLEAN), |ctx| {
        FieldFuture::new(async move {
            tokio::task::yield_now().await;
            Ok(Some(Value::from(ctx.args.get("of").is_some())))
        })
    });
    let of = InputValue::new("of", TypeRef::named_nn_list("Outer"));
    let schema = dynamic::Schema::build("Query", None, None)
        .register(Object::new("Query").field(keep.argument(of)))
        .register(outer)
        .register(inner)
        .finish()
        .unwrap();
    let objects = Value::List(vec![value!({}); VALUES / FIELDS / 3]);
    let variables = Variables::from_value(value!({ "v": objects }));
    let request = Request::new(query("[Outer!]")).variables(variables);
    let start = counting::Start::now();
    let response = schema.execute(request).await;
    let peak = start.cost().peak;
    assert_eq!(response.errors, []);
    assert_fits("objects of defaults", peak);
}
