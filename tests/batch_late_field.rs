// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Objects that are resolved together, with a field that cannot be written at once,
//! of which some are null because of another field.

#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use graphql_turbo::*;

/// Its numbers are none, so they are errors.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Item {
    ratio: Option<f64>,
    weight: f64,
    #[graphql(skip)]
    is_broken: bool,
}

#[ComplexObject]
impl Item {
    async fn fails(&self) -> Result<i32> {
        if self.is_broken {
            Err("no".into())
        } else {
            Ok(1)
        }
    }

    #[graphql(batch)]
    async fn batched(items: &[&Self]) -> Vec<i32> {
        vec![2; items.len()]
    }
}

struct Query;

#[Object]
impl Query {
    async fn items(&self, broken: Vec<bool>) -> Vec<Option<Item>> {
        broken
            .into_iter()
            .map(|is_broken| {
                Some(Item {
                    ratio: Some(f64::NAN),
                    weight: f64::NAN,
                    is_broken,
                })
            })
            .collect()
    }
}

const NAN: &str = "Float cannot represent the value NaN.";

/// Checks the data, and the message and the path of each error.
#[track_caller]
fn check(response: &Response, data: &str, errors: &[(&str, &str)]) {
    assert_eq!(serde_json::to_string(&response.data).unwrap(), data);
    let found: Vec<_> = response
        .errors
        .iter()
        .map(|err| {
            let path = serde_json::to_string(&err.path()).unwrap();
            (err.message.to_string(), path)
        })
        .collect();
    let expected: Vec<_> = errors
        .iter()
        .map(|(message, path)| ((*message).to_owned(), (*path).to_owned()))
        .collect();
    assert_eq!(found, expected);
}

async fn run(query: &str) -> Response {
    Schema::new(Query, EmptyMutation, EmptySubscription)
        .unwrap()
        .execute(query)
        .await
}

#[tokio::test]
async fn every_object_is_null() {
    check(
        &run("{ items(broken: [true]) { ratio fails batched } }").await,
        r#"{"items":[null]}"#,
        &[("no", r#"["items",0,"fails"]"#)],
    );
    check(
        &run("{ items(broken: [true, true]) { ratio fails batched } }").await,
        r#"{"items":[null,null]}"#,
        &[
            ("no", r#"["items",0,"fails"]"#),
            ("no", r#"["items",1,"fails"]"#),
        ],
    );
    check(
        &run("{ items(broken: [true, true, true]) { ratio fails batched } }").await,
        r#"{"items":[null,null,null]}"#,
        &[
            ("no", r#"["items",0,"fails"]"#),
            ("no", r#"["items",1,"fails"]"#),
            ("no", r#"["items",2,"fails"]"#),
        ],
    );
}

#[tokio::test]
async fn one_object_is_null() {
    check(
        &run("{ items(broken: [false, true, false]) { ratio fails batched } }").await,
        r#"{"items":[{"ratio":null,"fails":1,"batched":2},null,{"ratio":null,"fails":1,"batched":2}]}"#,
        &[
            (NAN, r#"["items",0,"ratio"]"#),
            ("no", r#"["items",1,"fails"]"#),
            (NAN, r#"["items",2,"ratio"]"#),
        ],
    );
    // The last one, whose place is behind all of the text that is left.
    check(
        &run("{ items(broken: [false, true]) { ratio fails batched } }").await,
        r#"{"items":[{"ratio":null,"fails":1,"batched":2},null]}"#,
        &[
            (NAN, r#"["items",0,"ratio"]"#),
            ("no", r#"["items",1,"fails"]"#),
        ],
    );
}

/// A late field may be what makes its object null. The error is of that object, and
/// not of the one before it, whose late field had the same place.
#[tokio::test]
async fn a_late_field_makes_an_object_null() {
    check(
        &run("{ items(broken: [true, false]) { weight fails batched } }").await,
        r#"{"items":[null,null]}"#,
        &[
            ("no", r#"["items",0,"fails"]"#),
            (NAN, r#"["items",1,"weight"]"#),
        ],
    );
}
