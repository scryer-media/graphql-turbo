// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What resolvers return, and what their futures hold, is dropped once: when the
//! response is there, when something fails, and when nobody waits any more.

#![cfg(feature = "resolvers")]

use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::{Arc, Mutex},
    task::{Context as Task, Poll, Waker},
};

use graphql_turbo::{
    DocumentCacheOptions, EmptyMutation, EmptySubscription, Object, Result, Schema,
};

/// How often each value was dropped.
#[derive(Clone, Default)]
struct Drops(Arc<Mutex<Vec<usize>>>);

impl Drops {
    fn value(&self) -> Item {
        let mut drops = self.0.lock().unwrap();
        drops.push(0);
        Item {
            number: drops.len() - 1,
            drops: self.clone(),
        }
    }
}

struct Item {
    number: usize,
    drops: Drops,
}

impl Drop for Item {
    fn drop(&mut self) {
        self.drops.0.lock().unwrap()[self.number] += 1;
    }
}

/// Is there after it was asked for this many times.
async fn turns(count: i32) {
    let mut left = count;
    poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(());
        }
        left -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

#[Object]
impl Item {
    async fn text(&self) -> String {
        "text".to_string()
    }

    async fn now(&self) -> Item {
        self.drops.value()
    }

    async fn later(&self, turns: i32) -> Item {
        let held = self.drops.value();
        crate::turns(turns).await;
        drop(held);
        self.drops.value()
    }

    async fn list(&self, turns: i32) -> Vec<Item> {
        let items = (0..3).map(|_| self.drops.value()).collect();
        crate::turns(turns).await;
        items
    }

    async fn maybe(&self, turns: i32) -> Option<Item> {
        let item = self.drops.value();
        crate::turns(turns).await;
        Some(item)
    }

    async fn fail(&self, turns: i32) -> Result<Item> {
        let _held = self.drops.value();
        crate::turns(turns).await;
        Err("failed".into())
    }
}

struct Query(Drops);

#[Object]
impl Query {
    async fn item(&self) -> Option<Item> {
        Some(self.0.value())
    }
}

const QUERIES: &[&str] = &[
    "{ item { now { text } later(turns: 1) { text } list(turns: 0) { text } } }",
    "{ item { a: later(turns: 3) { text } b: later(turns: 1) { now { text } } c: list(turns: 2) { later(turns: 1) { text } } } }",
    // The error takes the whole item with it, while others wait or are there.
    "{ item { a: later(turns: 5) { text } b: list(turns: 1) { text } fail(turns: 2) { text } c: now { text } } }",
    "{ item { a: now { text } fail(turns: 0) { text } b: later(turns: 1) { text } } }",
    "{ item { list(turns: 1) { later(turns: 1) { text } fail(turns: 3) { text } } later(turns: 9) { text } } }",
    // This one ends below it.
    "{ item { maybe(turns: 1) { a: list(turns: 4) { text } fail(turns: 2) { text } } later(turns: 2) { text } } }",
];

#[test]
fn values_and_futures_are_dropped_once() {
    let drops = Drops::default();
    let schema = Schema::build(Query(drops.clone()), EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    for query in QUERIES {
        // The plan is kept, so the second time it is known how much memory the
        // futures of an object need, and they share it.
        for _ in 0..2 {
            for polls in (1..20).chain([usize::MAX]) {
                let mut response = pin!(async { schema.execute(*query).await });
                let mut task = Task::from_waker(Waker::noop());
                let mut done = false;
                for _ in 0..polls {
                    if response.as_mut().poll(&mut task).is_ready() {
                        done = true;
                        break;
                    }
                }
                assert!(done || polls < 20, "{query}");
            }
            // `pin!` drops each at the end of its turn.
            let mut drops = drops.0.lock().unwrap();
            assert!(!drops.is_empty());
            assert!(drops.iter().all(|times| *times == 1), "{query}: {drops:?}");
            drops.clear();
        }
    }
}
