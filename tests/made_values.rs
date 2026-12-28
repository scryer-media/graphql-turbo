// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The values that the library makes for what a request leaves out, or writes shorter, count
//! like those that the request gives.

#![cfg(feature = "resolvers")]

use std::collections::{LinkedList, VecDeque};

use graphql_turbo::*;

type Deep = Vec<Vec<Vec<Vec<i32>>>>;
type OtherDeep = Vec<VecDeque<LinkedList<Vec<i32>>>>;

struct Query;

#[Object]
impl Query {
    async fn deep(&self, it: Deep) -> i32 {
        it.into_iter().flatten().flatten().flatten().sum()
    }

    async fn other_deep(&self, it: OtherDeep) -> i32 {
        it.into_iter().flatten().flatten().flatten().sum()
    }

    #[graphql(complexity = "it.len() + child_complexity")]
    async fn costly(&self, it: Deep) -> usize {
        it.len()
    }
}

async fn run(limit: usize, query: &str, variable: Value) -> Response {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_input_values(limit)
        .finish()
        .unwrap();
    let variables = Variables::from_value(value!({ "it": variable }));
    schema
        .execute(Request::new(query).variables(variables))
        .await
}

/// `query` reads its variable once, which the request has itself, and `made` values more.
async fn assert_made(query: &str, variable: Value, made: usize, data: Value) {
    let spare = made - query.len();
    let response = run(spare, query, variable.clone()).await;
    assert_eq!(response.errors, [], "{query}");
    assert_eq!(response.data, data, "{query}");
    let response = run(spare - 1, query, variable).await;
    assert_eq!(response.errors.len(), 1, "{query}");
    let error = &response.errors[0];
    assert_eq!(error.code, Some(ErrorCode::TooManyInputValues));
    assert_eq!(
        error.message,
        "The arguments of the request take too many values."
    );
    assert_eq!(error.extensions().get("limit"), Some(&value!(spare - 1)));
    assert_eq!(error.extensions().get("path"), None);
    assert_eq!(error.locations().len(), 1);
}

#[tokio::test]
async fn lists_around_single_values_count() {
    let numbers = value!((vec![1; 100]));
    // Three lists around each number.
    let query = "query($it: [[[[Int!]!]!]!]!) { deep(it: $it) }";
    assert_made(query, numbers.clone(), 300, value!({ "deep": 100 })).await;
    let query = "query($it: [[[[Int!]!]!]!]!) { otherDeep(it: $it) }";
    assert_made(query, numbers, 300, value!({ "otherDeep": 100 })).await;
}

#[tokio::test]
async fn lists_that_are_written_do_not_count_twice() {
    let query = "query($it: [[[[Int!]!]!]!]!) { deep(it: $it) }";
    let nested = Value::List(vec![value!([[[1]]]); 100]);
    let response = run(0, query, nested).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "deep": 100 }));
}

/// The complexity reads the argument before any resolver does.
#[tokio::test]
async fn lists_around_single_values_count_in_the_validation() {
    let query = "query($it: [[[[Int!]!]!]!]!) { costly(it: $it) }";
    let numbers = value!((vec![1; 100]));
    let response = run(0, query, numbers.clone()).await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
    assert_eq!(response.errors[0].path(), []);
    assert_eq!(response.data, Value::Null);
    assert_eq!(run(10_000, query, numbers).await.errors, []);
}
