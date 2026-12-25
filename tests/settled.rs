// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Objects of which only some have to wait. What is learnt from the first ones must not
//! leave out a field of the others, nor resolve one twice.

#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context as TaskContext, Poll, Waker},
};

use graphql_turbo::*;
use serde_json::{Value as Json, json};

/// Lets everything else go on first.
async fn turn() {
    let mut first = true;
    poll_fn(|cx| {
        if std::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

/// Polls to the end, and tells how often. What is not there soon never is.
fn polls<F: Future>(future: F) -> (F::Output, usize) {
    let mut future = pin!(future);
    let mut cx = TaskContext::from_waker(Waker::noop());
    for count in 1..100 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return (value, count);
        }
    }
    panic!("something is never polled");
}

/// How often each resolver was called.
#[derive(Clone, Default)]
struct Calls(Arc<[AtomicUsize; 3]>);

fn called(ctx: &Context<'_>, which: usize) {
    ctx.data_unchecked::<Calls>().0[which].fetch_add(1, Ordering::Relaxed);
}

const FIRST: usize = 0;
const LAST: usize = 1;
const INNER: usize = 2;

/// Waits only for its last field, if at all.
struct Item {
    number: i32,
    waits: bool,
}

#[Object]
impl Item {
    async fn first(&self, ctx: &Context<'_>) -> i32 {
        called(ctx, FIRST);
        self.number
    }

    async fn inner(&self) -> Inner {
        Inner(self.number)
    }

    async fn last(&self, ctx: &Context<'_>) -> i32 {
        called(ctx, LAST);
        if self.waits {
            turn().await;
        }
        -self.number
    }
}

/// Never waits.
struct Inner(i32);

#[Object]
impl Inner {
    async fn number(&self, ctx: &Context<'_>) -> i32 {
        called(ctx, INNER);
        self.0
    }
}

#[derive(Union)]
enum Any {
    Item(Item),
    Inner(Inner),
}

struct Query;

#[Object]
impl Query {
    async fn item(&self, number: i32, waits: bool) -> Item {
        Item { number, waits }
    }

    /// The one with this number waits.
    async fn items(&self, count: i32, waits: Option<i32>) -> Vec<Item> {
        let item = |number| Item {
            number,
            waits: waits == Some(number),
        };
        (0..count).map(item).collect()
    }

    /// Only one of them has a resolver that may wait.
    async fn any(&self, count: i32, item: i32) -> Vec<Any> {
        let any = |number| {
            if number == item {
                Any::Item(Item {
                    number,
                    waits: true,
                })
            } else {
                Any::Inner(Inner(number))
            }
        };
        (0..count).map(any).collect()
    }

    async fn rows(&self, waits: Option<i32>) -> Vec<Vec<Item>> {
        let item = |number| Item {
            number,
            waits: waits == Some(number),
        };
        (0..4)
            .map(|row| (3 * row..3 * row + 3).map(item).collect())
            .collect()
    }
}

struct Fixture(Vec<Schema<Query, EmptyMutation, EmptySubscription>>);

impl Fixture {
    /// One that forgets each plan, and one that keeps them.
    fn new() -> Self {
        let build = || Schema::build(Query, EmptyMutation, EmptySubscription);
        let cached = build().document_cache(DocumentCacheOptions::default());
        Self(vec![build().finish().unwrap(), cached.finish().unwrap()])
    }

    /// Runs it for each of the variables, more than once, as what is known after one is
    /// used for the next. `waits` tells whether it is there at the first poll.
    fn check(&self, query: &str, runs: &[(Value, Json, bool, [usize; 3])]) {
        for schema in &self.0 {
            for _ in 0..3 {
                for (variables, expected, waits, called) in runs {
                    let calls = Calls::default();
                    let request = Request::new(query)
                        .variables(Variables::from_value(variables.clone()))
                        .data(calls.clone());
                    let (response, polls) = polls(schema.execute(request));
                    assert!(response.is_ok(), "{:?}", response.errors);
                    assert_eq!(response.data.into_json().unwrap(), *expected);
                    assert_eq!(polls, 1 + usize::from(*waits), "{query} {variables}");
                    let calls = calls.0.each_ref().map(|it| it.load(Ordering::Relaxed));
                    assert_eq!(calls, *called, "{query} {variables}");
                }
            }
        }
    }
}

fn item(number: i32) -> Json {
    json!({ "first": number, "inner": { "number": number }, "last": -number })
}

#[test]
fn the_first_object_waits_for_its_last_field() {
    let run = |waits: bool| {
        let variables = value!({ "waits": waits });
        (variables, json!({ "item": item(7) }), waits, [1, 1, 1])
    };
    let query = "query($waits: Boolean!) { \
                 item(number: 7, waits: $waits) { first inner { number } last } }";
    Fixture::new().check(query, &[run(true), run(false), run(true)]);
    Fixture::new().check(query, &[run(false), run(true), run(false)]);
}

#[test]
fn a_late_item_of_a_list_is_the_first_to_wait() {
    let run = |waits: Option<i32>| {
        let items: Vec<_> = (0..600).map(item).collect();
        let variables = value!({ "waits": (Value::from_json(json!(waits)).unwrap()) });
        (
            variables,
            json!({ "items": items }),
            waits.is_some(),
            [600; 3],
        )
    };
    let query = "query($waits: Int) { \
                 items(count: 600, waits: $waits) { first inner { number } last } }";
    Fixture::new().check(query, &[run(Some(500)), run(None), run(Some(0))]);
    Fixture::new().check(query, &[run(None), run(Some(500)), run(Some(599))]);
}

#[test]
fn a_late_item_is_the_first_of_a_type_that_waits() {
    let run = |at: i32| {
        let any = |number| {
            if number == at {
                item(number)
            } else {
                json!({ "number": number })
            }
        };
        let items: Vec<_> = (0..600).map(any).collect();
        let waits = at < 600;
        let once = usize::from(waits);
        let variables = value!({ "item": at });
        (variables, json!({ "any": items }), waits, [once, once, 600])
    };
    let query = "query($item: Int!) { any(count: 600, item: $item) { \
                 ... on Inner { number } ... on Item { first inner { number } last } } }";
    // The number 600 is none of them, so that type does not come.
    Fixture::new().check(query, &[run(500), run(600), run(0)]);
    Fixture::new().check(query, &[run(600), run(600), run(600), run(500), run(599)]);
}

#[test]
fn lists_in_lists() {
    let run = |waits: Option<i32>| {
        let row = |row: i32| (3 * row..3 * row + 3).map(item).collect::<Vec<_>>();
        let rows: Vec<_> = (0..4).map(row).collect();
        let variables = value!({ "waits": (Value::from_json(json!(waits)).unwrap()) });
        (variables, json!({ "rows": rows }), waits.is_some(), [12; 3])
    };
    let query = "query($waits: Int) { rows(waits: $waits) { first inner { number } last } }";
    Fixture::new().check(query, &[run(Some(7)), run(None), run(Some(11))]);
    Fixture::new().check(query, &[run(None), run(Some(0)), run(None)]);
}

#[test]
fn an_object_that_two_fragments_ask_for() {
    let run = |waits: bool| {
        let variables = value!({ "waits": waits });
        (variables, json!({ "item": item(3) }), waits, [1, 1, 1])
    };
    let query = "query($waits: Boolean!) { ...A ...B } \
                 fragment A on Query { item(number: 3, waits: $waits) { first ...C } } \
                 fragment B on Query { item(number: 3, waits: $waits) { ...C last } } \
                 fragment C on Item { inner { number } }";
    Fixture::new().check(query, &[run(true), run(false)]);
    Fixture::new().check(query, &[run(false), run(true)]);
}
