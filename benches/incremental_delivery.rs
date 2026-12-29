// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an object with a deferred part takes, and an item of a list that is streamed. Each
//! number is the difference between 2,000 and 1,000 of them, for one.
//!
//! ```sh
//! cargo bench --bench incremental_delivery --features incremental-delivery
//! ```

#[allow(dead_code, unsafe_code)]
#[path = "../tests/support/counting.rs"]
mod counting;

use std::{
    future::poll_fn,
    pin::pin,
    task::{Context as Task, Poll, Waker},
};

use counting::{Cost, Start};
use futures_util::Stream;
use graphql_turbo::*;

struct Row(i32);

#[Object]
impl Row {
    async fn id(&self) -> i32 {
        self.0
    }
    async fn ready(&self) -> i32 {
        self.0
    }
    /// Waits one turn.
    async fn turn(&self) -> i32 {
        let mut waited = false;
        poll_fn(|cx| {
            if std::mem::replace(&mut waited, true) {
                return Poll::Ready(());
            }
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        self.0
    }
    /// Waits as many turns as there are rows before it, so each is there on its own.
    async fn after(&self) -> i32 {
        let mut left = self.0;
        poll_fn(|cx| {
            if left == 0 {
                return Poll::Ready(());
            }
            left -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        self.0
    }
    async fn one(&self) -> Vec<Row> {
        vec![Row(self.0)]
    }
    async fn never(&self) -> i32 {
        std::future::pending().await
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self, count: i32) -> Vec<Row> {
        (0..count).map(Row).collect()
    }
}

/// The payloads until there is none without waiting for something else, and the most to ask.
fn run(
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    query: &str,
    most: usize,
) -> (Cost, usize) {
    let start = Start::now();
    let mut stream = pin!(schema.execute_stream(Request::new(query).accept_parts()));
    let mut cx = Task::from_waker(Waker::noop());
    let mut payloads = 0;
    // Enough turns for all that takes one.
    for _ in 0..20_000 {
        match stream.as_mut().poll_next(&mut cx) {
            Poll::Ready(Some(response)) => {
                let is_error = response.is_err();
                assert!(!is_error, "{:?}", response.errors);
                payloads += 1;
                if payloads == most {
                    break;
                }
            }
            Poll::Ready(None) => break,
            Poll::Pending => {}
        }
    }
    (start.cost(), payloads)
}

fn main() {
    let limits = usize::MAX;
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_complexity(limits)
        .finish()
        .unwrap();
    println!("case                  instructions  allocations  allocated  kept  payloads");
    let cases = [
        ("whole, ready", "{ id ready }", "", usize::MAX),
        ("part, ready", "{ id ... @defer { ready } }", "", usize::MAX),
        ("whole, a turn", "{ id turn }", "", usize::MAX),
        ("part, a turn", "{ id ... @defer { turn } }", "", usize::MAX),
        // Whatever is held while the first payload is there.
        ("whole, waits", "{ id never }", "", usize::MAX),
        ("part, waits", "{ id ... @defer { never } }", "", 1),
        ("stream, ready", "{ id ready }", "@stream", usize::MAX),
        ("stream, a turn", "{ id turn }", "@stream", usize::MAX),
        // The first payload, with a list in each row of which all is left for later.
        ("whole, a list", "{ id one { id } }", "", usize::MAX),
        ("first of streams", "{ id one @stream { id } }", "", 1),
        // A payload for each. Most of it is asking the others again.
        ("whole, on its own", "{ id after }", "", usize::MAX),
        ("stream, on its own", "{ id after }", "@stream", usize::MAX),
        (
            "part, on its own",
            "{ id ... @defer { after } }",
            "",
            usize::MAX,
        ),
    ];
    for (name, fields, directive, most) in cases {
        let of = |count: i32| {
            let query = format!("{{ rows(count: {count}) {directive} {fields} }}");
            // The plan is there.
            run(&schema, &query, most);
            run(&schema, &query, most)
        };
        let ((one, _), (two, payloads)) = (of(1000), of(2000));
        println!(
            "{name:<20} {:>13.0} {:>12.2} {:>10.0} {:>5.0} {payloads:>9}",
            (two.instructions as f64 - one.instructions as f64) / 1000.0,
            (two.allocations as f64 - one.allocations as f64) / 1000.0,
            (two.bytes as f64 - one.bytes as f64) / 1000.0,
            (two.kept - one.kept) as f64 / 1000.0,
        );
    }
}
