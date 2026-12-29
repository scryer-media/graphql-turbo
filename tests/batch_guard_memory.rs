// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the guard of a resolver for many objects allocates. On its own, since it counts
//! every allocation of the thread.

#![cfg(feature = "resolvers")]

use futures_util::FutureExt;
use graphql_turbo::*;

#[allow(dead_code, unsafe_code)] // Only the allocations are looked at.
#[path = "support/counting.rs"]
mod counting;

struct Is(bool);

impl Guard for Is {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        if self.0 { Ok(()) } else { Err("no".into()) }
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    open: bool,
}

#[ComplexObject]
impl Row {
    #[graphql(batch)]
    async fn plain(rows: &[&Self]) -> Vec<i32> {
        vec![1; rows.len()]
    }

    #[graphql(batch, guard = "Is(self.open)")]
    async fn asked(rows: &[&Self]) -> Vec<i32> {
        vec![1; rows.len()]
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self, len: usize) -> Vec<Row> {
        (0..len).map(|_| Row { open: true }).collect()
    }
}

fn allocations(field: &str, len: usize) -> u64 {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = format!("{{ rows(len: {len}) {{ {field} }} }}");
    let run = || {
        let request = Request::new(query.as_str());
        let start = counting::Start::now();
        let response = schema.execute(request).now_or_never().unwrap();
        let allocations = start.cost().allocations;
        assert!(response.is_ok(), "{:?}", response.errors);
        allocations
    };
    // What the schema remembers of a query is there after the first time.
    run();
    run()
}

/// Asking takes the lists that the objects are asked about in, which get longer a few times.
/// Nothing is allocated for the resolver on top of that unless one object was refused.
#[test]
fn a_guard_that_lets_all_through_allocates_no_more_than_to_ask() {
    for (len, to_ask) in [(1, 6), (10, 9), (1_000, 15)] {
        let (plain, asked) = (allocations("plain", len), allocations("asked", len));
        assert!(asked <= plain + to_ask, "{len}: {asked} and {plain}");
    }
}
