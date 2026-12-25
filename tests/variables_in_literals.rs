// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Variables in a list or an object that is written in the query.

#![cfg(feature = "resolvers")]

use futures_util::FutureExt;
use graphql_turbo::*;

#[derive(InputObject, Debug)]
struct Inner {
    a: MaybeUndefined<i32>,
    #[graphql(default = 5)]
    b: i32,
}

#[derive(InputObject, Debug)]
struct Outer {
    name: Option<String>,
    inner: Option<Inner>,
    all: Option<Vec<Option<i32>>>,
    #[graphql(flatten)]
    more: Inner,
}

#[derive(OneofObject, Debug)]
enum Pick {
    Number(i32),
    Text(String),
}

struct Query;

#[Object]
impl Query {
    async fn outer(&self, it: Outer) -> String {
        format!("{it:?}")
    }

    async fn list(&self, it: Vec<Option<i32>>) -> String {
        format!("{it:?}")
    }

    async fn nested(&self, it: Vec<Vec<i32>>) -> String {
        format!("{it:?}")
    }

    async fn pick(&self, it: Pick) -> String {
        format!("{it:?}")
    }

    async fn json(&self, it: Json<serde_json::Value>) -> String {
        it.0.to_string()
    }

    async fn texts(&self, it: Vec<String>) -> usize {
        it.iter().map(String::len).sum()
    }

    async fn number(&self, it: i32) -> i32 {
        it
    }
}

fn run(query: &str, variables: Value) -> Response {
    Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .execute(Request::new(query).variables(Variables::from_value(variables)))
        .now_or_never()
        .unwrap()
}

/// The value of the only field.
fn answer(query: &str, variables: Value) -> String {
    let response = run(query, variables);
    assert_eq!(response.errors, []);
    let Ok(Value::Object(fields)) = response.data.into_tree() else {
        panic!("no data");
    };
    let Some(Value::String(text)) = fields.values().next() else {
        panic!("no text");
    };
    text.clone()
}

/// The only error, with where it is.
fn error(query: &str, variables: Value) -> (String, u32, u32) {
    let response = run(query, variables);
    let [error] = response.errors.as_slice() else {
        panic!("{:?}", response.errors);
    };
    let at = error.locations()[0];
    (error.message.clone(), at.line, at.column)
}

#[test]
fn a_variable_that_is_left_out_leaves_out_the_field() {
    let query = "query($a: Int, $b: Int = 8, $n: String) {
        outer(it: { a: $a, b: $b, name: $n, inner: { a: $a } })
    }";
    assert_eq!(
        answer(query, value!({})),
        "Outer { name: None, inner: Some(Inner { a: Undefined, b: 5 }), all: None, \
         more: Inner { a: Undefined, b: 8 } }"
    );
    assert_eq!(
        answer(query, value!({ "a": null, "b": 1, "n": "text" })),
        "Outer { name: Some(\"text\"), inner: Some(Inner { a: Null, b: 5 }), all: None, \
         more: Inner { a: Null, b: 1 } }"
    );
    assert_eq!(
        answer(query, value!({ "a": 3 })),
        "Outer { name: None, inner: Some(Inner { a: Value(3), b: 5 }), all: None, \
         more: Inner { a: Value(3), b: 8 } }"
    );
}

#[test]
fn a_variable_that_is_left_out_is_null_in_a_list() {
    let query = "query($a: Int, $b: Int = 8) { list(it: [1, $a, $b, null]) }";
    assert_eq!(answer(query, value!({})), "[Some(1), None, Some(8), None]");
    assert_eq!(
        answer(query, value!({ "a": 2, "b": null })),
        "[Some(1), Some(2), None, None]"
    );
}

#[test]
fn a_single_value_is_a_list() {
    assert_eq!(answer("{ nested(it: 1) }", value!({})), "[[1]]");
    assert_eq!(
        answer(
            "query($a: Int!, $l: [Int!]!) { nested(it: [[$a, 2], $l]) }",
            value!({ "a": 1, "l": 3 })
        ),
        "[[1, 2], [3]]"
    );
}

#[test]
fn a_oneof_object_needs_the_variable() {
    let query = "query($n: Int!) { pick(it: { number: $n }) }";
    assert_eq!(answer(query, value!({ "n": 4 })), "Number(4)");
    let text = "query($t: String!) { pick(it: { text: $t }) }";
    assert_eq!(answer(text, value!({ "t": "four" })), "Text(\"four\")");
}

#[test]
fn a_scalar_gets_a_copy_with_the_variables() {
    let query = r#"query($a: Int, $b: JSON) {
        json(it: { none: $a, on: true, one: [1, $a, { two: $b }], some: "text" })
    }"#;
    assert_eq!(
        answer(query, value!({ "b": { "x": [1.5, null] } })),
        r#"{"on":true,"one":[1,null,{"two":{"x":[1.5,null]}}],"some":"text"}"#
    );
}

#[test]
fn an_error_in_a_literal_tells_where_it_is() {
    let (message, line, column) = error(
        "query($a: Int!) {\n  outer(it: { a: 1, inner: { a: 1, b: $a }, all: [1, 9999999999] })\n}",
        value!({ "a": 1 }),
    );
    assert!(
        message.contains("9999999999") || message.contains("Int"),
        "{message}"
    );
    assert_eq!((line, column), (2, 9));
}

/// A variable counts as often as it is there: more than what the request itself has.
#[test]
fn values_in_a_literal_are_counted() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_input_values(1000)
        .finish()
        .unwrap();
    let run = |len: usize| {
        let items = vec!["$a"; len].join(", ");
        let request = Request::new(format!("query($a: String!) {{ texts(it: [{items}]) }}"))
            .variables(Variables::from_value(value!({ "a": "text".repeat(1000) })));
        schema.execute(request).now_or_never().unwrap()
    };
    assert_eq!(run(10).errors, []);
    let error = &run(2000).errors[0];
    assert_eq!(
        error.message,
        "The arguments of the request take too many values."
    );
}

#[test]
fn whole_numbers_at_the_bounds() {
    for number in [i32::MIN, -1, 0, 1, i32::MAX] {
        let response = run(&format!("{{ number(it: {number}) }}"), value!({}));
        assert_eq!(response.errors, []);
        assert_eq!(response.data, value!({ "number": number }));
    }
    for number in [i64::from(i32::MIN) - 1, i64::from(i32::MAX) + 1] {
        let (message, ..) = error(&format!("{{ number(it: {number}) }}"), value!({}));
        assert!(message.contains("Int"), "{message}");
    }
}
