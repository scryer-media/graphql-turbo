// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What happens while an object has its memory for futures lent to a resolver.

#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use std::{
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use futures_util::FutureExt;
use graphql_turbo::*;

type Plain<Q> = Schema<Q, EmptyMutation, EmptySubscription>;

static SCHEMA: LazyLock<Plain<Query>> =
    LazyLock::new(|| Schema::new(Query, EmptyMutation, EmptySubscription).unwrap());
static OTHER: LazyLock<Plain<Other>> =
    LazyLock::new(|| Schema::new(Other, EmptyMutation, EmptySubscription).unwrap());

const WAITS: &str = "{ items { one two number } }";

fn run<Q: ObjectType + 'static>(schema: &Plain<Q>, query: &str) -> String {
    let response = schema.execute(query).now_or_never().unwrap();
    assert!(response.is_ok(), "{:?}", response.errors);
    response.data.to_string()
}

/// Its fields wait, so the second one has room for both of them.
struct Item(i32);

#[Object]
impl Item {
    async fn one(&self) -> String {
        ready(()).await;
        format!("one {}", self.0)
    }

    async fn two(&self) -> String {
        ready(()).await;
        format!("two {}", self.0)
    }

    async fn number(&self) -> i32 {
        self.0
    }

    /// Runs the same schema before it returns.
    async fn same(&self) -> String {
        run(&SCHEMA, WAITS)
    }

    async fn other(&self) -> String {
        run(&OTHER, WAITS)
    }

    /// The other one runs this one again.
    async fn both(&self) -> String {
        run(&OTHER, "{ items { one through two } }")
    }

    /// Runs it on a thread that has nothing lent.
    async fn elsewhere(&self) -> String {
        thread::spawn(|| run(&SCHEMA, WAITS)).join().unwrap()
    }

    async fn panics(&self) -> i32 {
        static CALLS: AtomicUsize = AtomicUsize::new(0);

        run(&OTHER, WAITS);
        assert!(CALLS.fetch_add(1, Ordering::Relaxed) == 0, "on purpose");
        self.0
    }
}

struct Query;

#[Object]
impl Query {
    async fn items(&self) -> Vec<Item> {
        (0..3).map(Item).collect()
    }
}

struct OtherItem(i32);

#[Object]
impl OtherItem {
    async fn one(&self) -> String {
        ready(()).await;
        format!("other one {}", self.0)
    }

    async fn two(&self) -> String {
        ready(()).await;
        format!("other two {}", self.0)
    }

    async fn number(&self) -> i32 {
        -self.0
    }

    async fn through(&self) -> String {
        run(&SCHEMA, WAITS)
    }
}

struct Other;

#[Object]
impl Other {
    async fn items(&self) -> Vec<OtherItem> {
        (0..3).map(OtherItem).collect()
    }
}

const SAME: &str = "{items: [{one: \"one 0\", two: \"two 0\", number: 0}, \
     {one: \"one 1\", two: \"two 1\", number: 1}, \
     {one: \"one 2\", two: \"two 2\", number: 2}]}";

const OTHERS: &str = "{items: [{one: \"other one 0\", two: \"other two 0\", number: 0}, \
     {one: \"other one 1\", two: \"other two 1\", number: -1}, \
     {one: \"other one 2\", two: \"other two 2\", number: -2}]}";

fn texts(query: &str, field: &str) -> Vec<String> {
    let response = SCHEMA.execute(query).now_or_never().unwrap();
    assert!(response.is_ok(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    let items = data["items"].as_array().unwrap();
    for (at, item) in items.iter().enumerate() {
        assert_eq!(item["one"], format!("one {at}"));
        assert_eq!(item["two"], format!("two {at}"));
    }
    let texts = items
        .iter()
        .map(|item| item[field].as_str().unwrap().into());
    texts.collect()
}

#[test]
fn a_resolver_runs_the_same_schema() {
    assert_eq!(texts("{ items { one same two } }", "same"), [SAME; 3]);
}

#[test]
fn a_resolver_runs_another_schema() {
    assert_eq!(texts("{ items { one other two } }", "other"), [OTHERS; 3]);
}

#[test]
fn a_resolver_runs_another_schema_that_runs_the_first() {
    for both in texts("{ items { one both two } }", "both") {
        for at in 0..3 {
            assert!(both.contains(&format!("one: \"other one {at}\"")), "{both}");
            assert!(both.contains(&format!("two: \"other two {at}\"")), "{both}");
        }
        let same = SAME.replace('"', "\\\"");
        assert_eq!(both.matches(&same).count(), 3, "{both}");
    }
}

#[test]
fn a_resolver_runs_it_on_another_thread() {
    assert_eq!(
        texts("{ items { one elsewhere two } }", "elsewhere"),
        [SAME; 3]
    );
}

#[test]
fn a_resolver_that_panics() {
    let query = "{ items { one panics two } }";
    let run_it = || SCHEMA.execute(query).now_or_never();
    // The second object has futures side by side by then.
    assert!(catch_unwind(AssertUnwindSafe(run_it)).is_err());
    // Nothing is lent after that, and nothing was lost.
    assert_eq!(run(&SCHEMA, WAITS), SAME);
    assert_eq!(texts("{ items { one same two } }", "same"), [SAME; 3]);
}
