// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The values that the library makes for what a request leaves out, or writes shorter, count
//! like those that the request gives.

#![cfg(feature = "resolvers")]

use std::collections::{LinkedList, VecDeque};

use graphql_turbo::*;

#[path = "support/items.rs"]
mod items;
use items::items;

#[derive(InputObject)]
struct Inner {
    #[graphql(default = 7)]
    number: i32,
    #[graphql(default)]
    names: Vec<String>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            number: 1,
            names: vec!["a".to_owned(), "b".repeat(64)],
        }
    }
}

/// 60 characters, and two quotes around them.
const SHORT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(InputObject)]
struct Numbers {
    id: i32,
    #[graphql(default_with = "vec![1, 2, 3]")]
    numbers: Vec<i32>,
}

#[derive(InputObject)]
struct Literals {
    id: i32,
    #[graphql(default = 7)]
    number: i32,
    #[graphql(default = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")]
    short: String,
    #[graphql(default = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")]
    long: String,
}

#[derive(InputObject)]
struct Nested {
    id: i32,
    #[graphql(default)]
    inner: Inner,
}

#[derive(InputObject)]
struct Optional {
    id: i32,
    more: Option<Vec<i32>>,
    #[graphql(skip)]
    skipped: Vec<Skipped>,
}

/// Not an input type.
struct Skipped;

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

    async fn numbers(&self, of: Vec<Numbers>) -> i32 {
        of.iter()
            .map(|it| it.id * it.numbers.iter().sum::<i32>())
            .sum()
    }

    async fn literals(&self, of: Vec<Literals>) -> bool {
        of.iter()
            .all(|it| it.id == 1 && it.number == 7 && it.short == SHORT && it.long.len() == 70)
    }

    async fn nested(&self, of: Vec<Nested>) -> i32 {
        of.iter()
            .map(|it| it.id * it.inner.number * it.inner.names.len() as i32)
            .sum()
    }

    async fn optional(&self, of: Vec<Optional>) -> bool {
        of.iter()
            .all(|it| it.id == 1 && it.more.is_none() && it.skipped.is_empty())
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
    let spare = made - items(query);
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

fn objects() -> Value {
    Value::List(vec![value!({ "id": 1 }); 100])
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

#[tokio::test]
async fn defaults_of_input_objects_count() {
    // The list and its three numbers.
    let query = "query($it: [Numbers!]!) { numbers(of: $it) }";
    assert_made(query, objects(), 400, value!({ "numbers": 600 })).await;
    // A number, a short text and a long one, which counts for two.
    let query = "query($it: [Literals!]!) { literals(of: $it) }";
    assert_made(query, objects(), 400, value!({ "literals": true })).await;
    // The object, the names of its two fields, the number, the list, and the texts with one
    // and two.
    let query = "query($it: [Nested!]!) { nested(of: $it) }";
    assert_made(query, objects(), 800, value!({ "nested": 200 })).await;
}

#[tokio::test]
async fn a_field_that_is_left_out_without_a_default_does_not_count() {
    let query = "query($it: [Optional!]!) { optional(of: $it) }";
    let response = run(0, query, objects()).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "optional": true }));
}

/// The digits that an exponent stands for are there once the number is read.
#[cfg(feature = "big-numbers")]
#[tokio::test]
async fn the_digits_of_an_exponent_count() {
    struct Query;

    #[Object]
    impl Query {
        async fn digits(&self, of: Vec<BigDecimal>) -> usize {
            of.iter().map(|it| it.as_str().len()).sum()
        }
    }

    let query = "query($it: [BigDecimal!]!) { digits(of: $it) }";
    let run = async |limit, number: &str| {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_input_values(limit)
            .finish()
            .unwrap();
        let numbers = Value::List(vec![number.into(); 100]);
        let variables = Variables::from_value(value!({ "it": numbers }));
        schema
            .execute(Request::new(query).variables(variables))
            .await
    };
    // 4,096 digits count for 64 more than a short text, and so do as many after the point.
    let spare = 6_400 - items(query);
    for (number, digits) in [("1e4095", 409_600), ("1E-4095", 409_700)] {
        let response = run(spare, number).await;
        assert_eq!(response.errors, [], "{number}");
        assert_eq!(response.data, value!({ "digits": digits }), "{number}");
        let response = run(spare - 1, number).await;
        assert_eq!(response.errors.len(), 1, "{number}");
        assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
    }
    // One that takes no more room than its text counts for that alone.
    assert_eq!(run(0, "1.5e3").await.errors, []);
}
