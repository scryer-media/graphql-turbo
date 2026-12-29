// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a document has beside the operation that runs takes nothing of a request.
//! On its own, since it counts every allocation of a thread.

#![cfg(feature = "resolvers")]

#[path = "support/counting.rs"]
#[allow(dead_code)]
mod counting;

use futures_util::FutureExt;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn a(&self) -> i32 {
        1
    }

    async fn b(&self) -> i32 {
        2
    }
}

fn schemas() -> [(
    &'static str,
    Schema<Query, EmptyMutation, EmptySubscription>,
); 4] {
    let build = || Schema::build(Query, EmptyMutation, EmptySubscription);
    let cache = DocumentCacheOptions::default();
    [
        ("kept", build().document_cache(cache)),
        // Not kept, so the document is only there for the request.
        (
            "no entries",
            build().document_cache(DocumentCacheOptions {
                entries: 0,
                ..cache
            }),
        ),
        (
            "too long",
            build().document_cache(DocumentCacheOptions {
                query_bytes: 10,
                ..cache
            }),
        ),
        ("no cache", build()),
    ]
    .map(|(name, schema)| (name, schema.finish().unwrap()))
}

fn execute(
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    query: &str,
    operation: &str,
    variables: Value,
) -> serde_json::Value {
    let request = Request::new(query)
        .operation_name(operation)
        .variables(Variables::from_value(variables));
    let response = schema.execute(request).now_or_never().unwrap();
    assert_eq!(response.errors, []);
    serde_json::to_value(response.data).unwrap()
}

/// The conditions of `Other` do not look at a variable that `This` does not have,
/// neither directly nor in a fragment.
#[test]
fn conditions_of_another_operation_take_nothing() {
    let conditions = (0..200).map(|at| format!("a{at}: a @skip(if: $no) "));
    let query = format!(
        "query This {{ a }} query Other($no: Boolean!) {{ ...F {conditions} }} \
         fragment F on Query {{ {conditions} }}",
        conditions = conditions.collect::<String>()
    );
    let small = value!({ "no": [1] });
    let large = value!({ "no": (vec![1; 10_000]) });
    for (name, schema) in schemas() {
        // The first time, and once the document is known.
        for _ in 0..2 {
            let [small, large] = [&small, &large].map(|variables| {
                let variables = variables.clone();
                let start = counting::Start::now();
                let data = execute(&schema, &query, "This", variables);
                let cost = start.cost();
                assert_eq!(data, serde_json::json!({ "a": 1 }));
                cost.bytes
            });
            // A single copy of the list has 320,000 bytes.
            assert!(
                large < small + 100_000,
                "{name}: {large} bytes instead of {small}"
            );
        }
    }
}

/// How a document is kept does not depend on the conditions of the others, and does on
/// its own, wherever they are.
#[test]
fn the_conditions_of_the_operation_decide() {
    let query = "query This($no: Boolean = true) { ...F } \
                 query That($no: Boolean! = false) { ...G b @include(if: $no) } \
                 query None { a } \
                 fragment F on Query { b ...G } \
                 fragment G on Query { a @skip(if: $no) }";
    let (a, b) = (serde_json::json!({ "a": 1 }), serde_json::json!({ "b": 2 }));
    let both = serde_json::json!({ "b": 2, "a": 1 });
    for (name, schema) in schemas() {
        for _ in 0..2 {
            for (operation, variables, expected) in [
                ("This", value!({}), &b),
                ("This", value!({ "no": true }), &b),
                ("This", value!({ "no": false }), &both),
                ("That", value!({}), &a),
                ("That", value!({ "no": true }), &b),
                ("That", value!({ "no": false }), &a),
                ("None", value!({}), &a),
                ("None", value!({ "no": true }), &a),
                ("None", value!({ "no": [1] }), &a),
            ] {
                let data = execute(&schema, query, operation, variables.clone());
                assert_eq!(data, *expected, "{name}: {operation} {variables}");
            }
        }
    }
}
