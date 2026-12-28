// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much memory a response takes whose rows wait. On its own, since it counts every
//! allocation of the thread.

#![cfg(feature = "resolvers")]

use std::{
    pin::pin,
    sync::Arc,
    task::{Context as Task, Poll, Waker},
};

use graphql_turbo::{extensions::*, *};

#[allow(dead_code, unsafe_code)] // Only the peak is looked at.
#[path = "support/counting.rs"]
mod counting;

const KB: usize = 1024;

/// How many turns each row waits.
#[derive(Clone, Copy, PartialEq, Eq, Enum)]
enum Turns {
    One,
    /// The first of a list waits until most others could be done.
    FirstLast,
    /// They are done in another order than theirs.
    Mixed,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    turns: u8,
}

#[ComplexObject]
impl Row {
    async fn b(&self) -> u8 {
        for _ in 0..self.turns {
            tokio::task::yield_now().await;
        }
        1
    }

    #[graphql(batch)]
    async fn both(rows: &[&Self]) -> Vec<u8> {
        tokio::task::yield_now().await;
        rows.iter().map(|_| 1).collect()
    }
}

struct Group;

#[Object]
impl Group {
    async fn rows(&self, len: usize, turns: Turns) -> Vec<Row> {
        rows(len, turns)
    }
}

fn rows(len: usize, turns: Turns) -> Vec<Row> {
    (0..len)
        .map(|at| Row {
            turns: match turns {
                Turns::One => 1,
                Turns::FirstLast if at == 0 => 100,
                Turns::FirstLast => 1,
                Turns::Mixed => 1 + (at * 7 % 5) as u8,
            },
        })
        .collect()
}

struct Query;

#[Object]
impl Query {
    async fn groups(&self, len: usize) -> Vec<Group> {
        (0..len).map(|_| Group).collect()
    }

    async fn rows(&self, len: usize, turns: Turns) -> Vec<Row> {
        rows(len, turns)
    }
}

/// Is told of every field and of every item.
struct Told;

impl ExtensionFactory for Told {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Told {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(next.run(ctx, info))
    }
}

/// How long the response is, and the most memory it took.
fn run(waiting: usize, query: &str) -> (usize, usize) {
    peak_of(
        &Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_waiting(waiting)
            .finish()
            .unwrap(),
        query,
    )
}

fn peak_of(
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    query: &str,
) -> (usize, usize) {
    let start = counting::Start::now();
    let response = {
        let mut answer = pin!(schema.execute(query));
        loop {
            // `yield_now` wakes outside of a runtime as well.
            if let Poll::Ready(response) =
                answer.as_mut().poll(&mut Task::from_waker(Waker::noop()))
            {
                break response;
            }
        }
    };
    assert!(response.is_ok(), "{:?}", response.errors);
    let text = response.into_json_text();
    let peak = start.cost().peak;
    (text.len(), usize::try_from(peak).unwrap())
}

/// A response may have 256 MiB of text unless a schema says otherwise, and is to take less
/// than 2 GiB: eight times that. These rows are as small as rows get, and take at most six
/// and a half times their text.
#[test]
fn rows_that_wait_take_a_few_times_their_text() {
    // What a schema lets wait at once does not get more with the rows, so there are few.
    for (waiting, query) in [
        (64, "{ rows(len: 20000, turns: ONE) { b } }"),
        (64, "{ rows(len: 20000, turns: MIXED) { b } }"),
        (64, "{ rows(len: 20000, turns: FIRST_LAST) { b } }"),
        (64, "{ rows(len: 20000, turns: ONE) { b c: b d: b e: b } }"),
        (64, "{ rows(len: 20000, turns: ONE) { both } }"),
        (64, "{ rows(len: 20000, turns: ONE) { both b } }"),
        (
            64,
            "{ groups(len: 5000) { rows(len: 4, turns: ONE) { b } } }",
        ),
        (
            64,
            "{ groups(len: 200) { rows(len: 100, turns: ONE) { b } } }",
        ),
        (
            64,
            "{ groups(len: 200) { rows(len: 100, turns: FIRST_LAST) { b } } }",
        ),
        // Nearly all of the rows are done before their turn.
        (
            256,
            "{ groups(len: 20) { rows(len: 1000, turns: FIRST_LAST) { b } } }",
        ),
    ] {
        let (len, peak) = run(waiting, query);
        println!("{query}: {} KB for {} KB", peak / KB, len / KB);
        assert!(2 * peak <= 13 * len, "{query}: {} KB", peak / KB);
    }
}

/// When all rows wait at once, there is a future for each, with what its fields borrow. It
/// has nothing twice.
#[test]
fn a_row_that_waits_takes_little_memory() {
    const ROWS: usize = 10_000;
    for query in [
        "{ rows(len: 10000, turns: ONE) { b } }",
        "{ rows(len: 10000, turns: ONE) { __typename turns b } }",
    ] {
        let (_, peak) = run(16 * KB, query);
        println!("{query}: {} bytes for each row", peak / ROWS);
        assert!(peak <= 640 * ROWS, "{query}: {} bytes", peak / ROWS);
    }
}

/// The same rows when an extension is told of each of them, and of the fields in them.
#[test]
fn a_row_that_an_extension_is_told_of_takes_little_memory() {
    const ROWS: usize = 10_000;
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .extension(Told)
        .limit_waiting(16 * KB)
        .finish()
        .unwrap();
    let (_, peak) = peak_of(&schema, "{ rows(len: 10000, turns: ONE) { b } }");
    println!("{} bytes for each row", peak / ROWS);
    assert!(peak <= 1660 * ROWS, "{} bytes", peak / ROWS);
}
