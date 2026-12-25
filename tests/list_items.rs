// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The items of a list are written as far as they are there, and the rest waits.
//! No resolver runs twice for it.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::*;

type Calls = Arc<AtomicUsize>;

struct Now(i32, Calls);

#[Object]
impl Now {
    async fn id(&self) -> Result<i32> {
        self.1.fetch_add(1, Ordering::Relaxed);
        if self.0 < 0 {
            Err("below zero".into())
        } else {
            Ok(self.0)
        }
    }

    async fn note(&self) -> Result<Option<String>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        if self.0 == 7 {
            Err("no note".into())
        } else {
            Ok(Some(format!("\"{}\"", self.0)))
        }
    }
}

struct Later(i32, Calls);

#[Object]
impl Later {
    async fn id(&self) -> i32 {
        self.1.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        self.0
    }

    async fn inner(&self) -> Vec<Item> {
        vec![Now(self.0 + 1, self.1.clone()).into()]
    }
}

#[derive(Union)]
enum Item {
    Now(Now),
    Later(Later),
}

struct Query(Calls);

impl Query {
    fn list(&self, kinds: &str) -> Vec<Item> {
        kinds
            .split(',')
            .filter(|kind| !kind.is_empty())
            .map(|kind| {
                let (kind, id) = kind.split_at(1);
                let id = id.parse().unwrap();
                match kind {
                    "n" => Now(id, self.0.clone()).into(),
                    _ => Later(id, self.0.clone()).into(),
                }
            })
            .collect()
    }
}

#[Object]
impl Query {
    async fn items(&self, kinds: String) -> Vec<Item> {
        self.list(&kinds)
    }

    async fn maybe(&self, kinds: String) -> Option<Vec<Item>> {
        Some(self.list(&kinds))
    }

    async fn maybe_items(&self, kinds: String) -> Vec<Option<Item>> {
        self.list(&kinds).into_iter().map(Some).collect()
    }

    async fn floats(&self) -> Option<Vec<f64>> {
        Some(vec![1.5, f64::NAN, 2.0])
    }
}

const FIELDS: &str = "{ ... on Now { id note } ... on Later { id inner { ... on Now { id } } } }";

/// The response to a query for a list, and how many resolvers of its items ran.
async fn run(field: &str, kinds: &str) -> (String, usize) {
    let calls = Calls::default();
    let schema = Schema::new(Query(calls.clone()), EmptyMutation, EmptySubscription).unwrap();
    let query = format!("{{ {field}(kinds: \"{kinds}\") {FIELDS} }}");
    let response = schema.execute(query).await;
    let errors: Vec<_> = response
        .errors
        .iter()
        .map(|err| format!("{} {:?}", err.message, err.path()))
        .collect();
    let data = json::to_string(&response.data).unwrap();
    (
        format!("{data}{}", errors.concat()),
        calls.load(Ordering::Relaxed),
    )
}

#[tokio::test]
async fn items_that_are_there() {
    assert_eq!(run("items", "").await, (r#"{"items":[]}"#.to_owned(), 0));
    assert_eq!(
        run("items", "n1,n2,n3").await,
        (
            concat!(
                r#"{"items":[{"id":1,"note":"\"1\""},{"id":2,"note":"\"2\""},"#,
                r#"{"id":3,"note":"\"3\""}]}"#
            )
            .to_owned(),
            6
        )
    );
}

#[tokio::test]
async fn items_that_wait_after_some_that_do_not() {
    assert_eq!(
        run("items", "n1,n2,l3,n4,l5").await,
        (
            concat!(
                r#"{"items":[{"id":1,"note":"\"1\""},{"id":2,"note":"\"2\""},"#,
                r#"{"id":3,"inner":[{"id":4}]},{"id":4,"note":"\"4\""},"#,
                r#"{"id":5,"inner":[{"id":6}]}]}"#
            )
            .to_owned(),
            10
        )
    );
    assert_eq!(
        run("items", "l1,n2").await,
        (
            r#"{"items":[{"id":1,"inner":[{"id":2}]},{"id":2,"note":"\"2\""}]}"#.to_owned(),
            4
        )
    );
}

#[tokio::test]
async fn an_item_that_fails() {
    let failed = r#"below zero [Field("items"), Index(1), Field("id")]"#;
    assert_eq!(
        run("items", "n1,n-2,n3").await,
        (format!("null{failed}"), 3)
    );

    let failed = r#"below zero [Field("maybe"), Index(1), Field("id")]"#;
    assert_eq!(
        run("maybe", "n1,n-2,n3").await,
        (format!(r#"{{"maybe":null}}{failed}"#), 3)
    );

    let failed = r#"below zero [Field("maybe"), Index(2), Field("id")]"#;
    assert_eq!(
        run("maybe", "n1,l2,n-3").await,
        (format!(r#"{{"maybe":null}}{failed}"#), 5)
    );

    let failed = r#"below zero [Field("maybeItems"), Index(1), Field("id")]"#;
    assert_eq!(
        run("maybeItems", "n1,n-2,n3").await,
        (
            format!(
                "{}{failed}",
                concat!(
                    r#"{"maybeItems":[{"id":1,"note":"\"1\""},null,"#,
                    r#"{"id":3,"note":"\"3\""}]}"#
                )
            ),
            5
        )
    );

    let failed = r#"no note [Field("items"), Index(0), Field("note")]"#;
    assert_eq!(
        run("items", "n7,l1").await,
        (
            format!(
                "{}{failed}",
                r#"{"items":[{"id":7,"note":null},{"id":1,"inner":[{"id":2}]}]}"#
            ),
            4
        )
    );
}

#[tokio::test]
async fn a_scalar_in_a_list_that_has_no_text() {
    let schema = Schema::new(Query(Calls::default()), EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ floats }").await;
    assert_eq!(
        json::to_string(&response.data).unwrap(),
        r#"{"floats":null}"#
    );
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0].path(),
        [PathSegment::Field("floats".into()), PathSegment::Index(1)]
    );
}
