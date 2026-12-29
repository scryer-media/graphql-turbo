// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much memory a request takes for what it leaves for later. The library counts that,
//! and leaves no more once a request has as much as it may. So a request never takes more
//! than what is counted, whatever its objects and lists have left. This is on its own, since
//! it counts every allocation of the thread.

#![cfg(feature = "incremental-delivery")]

use std::{
    pin::Pin,
    task::{Context as Task, Poll, Waker},
};

use futures_util::Stream;
use graphql_turbo::*;

#[allow(dead_code, unsafe_code)] // Only some of it is looked at.
#[path = "support/counting.rs"]
mod counting;

const MB: i64 = 1024 * 1024;

/// What a request may have before it leaves nothing more for later: three quarters of the
/// memory for what waits.
const MOST: i64 = 96 * MB;

#[derive(Clone, Copy, SimpleObject)]
#[graphql(complex)]
struct Item {
    id: usize,
}

#[ComplexObject]
impl Item {
    async fn next(&self) -> Item {
        *self
    }

    async fn waits(&self) -> usize {
        tokio::task::yield_now().await;
        self.id
    }

    async fn items(&self, count: usize) -> Vec<Item> {
        vec![*self; count]
    }

    #[graphql(batch)]
    async fn batched(items: &[&Self]) -> Vec<usize> {
        items.iter().map(|item| item.id).collect()
    }
}

/// The same but for the field that is resolved for many.
#[cfg(feature = "dynamic-schema")]
fn of_names() -> dynamic::Schema {
    use dynamic::*;

    let int = || TypeRef::named_nn(TypeRef::INT);
    let item = Object::new("Item")
        .field(Field::new("id", int(), |_| {
            FieldFuture::Value(Some(FieldValue::value(0)))
        }))
        .field(Field::new("next", TypeRef::named_nn("Item"), |_| {
            FieldFuture::Value(Some(FieldValue::owned_any(())))
        }))
        .field(Field::new("waits", int(), |_| {
            FieldFuture::new(async {
                tokio::task::yield_now().await;
                Ok(Some(FieldValue::value(0)))
            })
        }))
        .field(
            Field::new("items", TypeRef::named_nn_list_nn("Item"), |ctx| {
                FieldFuture::new(async move {
                    let count = ctx.args.try_get("count")?.u64()?;
                    let items = (0..count).map(|_| FieldValue::owned_any(()));
                    Ok(Some(FieldValue::list(items)))
                })
            })
            .argument(InputValue::new("count", int())),
        );
    let schema = Schema::build("Item", None, None).register(item);
    schema.finish().unwrap()
}

type Responses<'a> = Pin<Box<dyn Stream<Item = Response> + Send + 'a>>;

fn next(responses: &mut Responses<'_>) -> Option<Response> {
    let mut task = Task::from_waker(Waker::noop());
    loop {
        // What waits can go on at once.
        if let Poll::Ready(response) = responses.as_mut().poll_next(&mut task) {
            return response;
        }
    }
}

/// Runs a query for so many objects with these fields. Gives how many parts and streams the
/// first response tells of, and what the request has once that is gone.
fn run<'a>(
    count: usize,
    fields: &str,
    execute: impl FnOnce(Request) -> Responses<'a>,
) -> (usize, i64) {
    let query = format!("{{ items(count: {count}) {{ {fields} }} }}");
    let mut responses = execute(Request::new(query).accept_parts());
    let start = counting::Start::now();
    let first = next(&mut responses).unwrap();
    assert_eq!(first.errors, []);
    let told = first.delivery().map_or(0, |told| told.pending.len());
    drop(first);
    let has = start.cost().kept;

    let start = counting::Start::now();
    while let Some(response) = next(&mut responses) {
        assert_eq!(response.errors, []);
    }
    // It has no more than what waits may have while it sends the others.
    let most = has + start.cost().peak;
    let fields = &fields[..fields.len().min(100)];
    assert!(most <= 128 * MB, "{fields}: {most}");
    (told, has)
}

const PART: &str = "... @defer { next { id } }";
const STREAM: &str = "items(count: 1) @stream { next { id } }";

/// Runs queries with these fields for more objects than there is memory for.
fn check(all: &[&str]) {
    let of_rust = Schema::new(Item { id: 0 }, EmptyMutation, EmptySubscription).unwrap();
    #[cfg(feature = "dynamic-schema")]
    let of_names = of_names();

    let check = |fields: &str, (told, has): (usize, i64)| {
        let fields = &fields[..fields.len().min(100)];
        assert!(told > 0, "{fields}");
        assert!(has <= MOST, "{fields}: {has} for {told}");
        // If far too much were counted, it would leave less than it can.
        assert!(has >= MOST / 2, "{fields}: {has} for {told}");
    };
    for fields in all {
        let execute = |request| -> Responses<'_> { Box::pin(of_rust.execute_stream(request)) };
        check(fields, run(40_000, fields, execute));
        #[cfg(feature = "dynamic-schema")]
        if !fields.contains("batched") {
            let execute = |request| -> Responses<'_> { Box::pin(of_names.execute_stream(request)) };
            check(fields, run(40_000, fields, execute));
        }
    }
}

#[test]
fn parts_take_no_more_than_is_counted() {
    check(&[
        &format!("id {PART}"),
        &format!("waits {PART}"),
        &format!("id {PART} ... @defer {{ a: next {{ id }} }} ... @defer {{ b: next {{ id }} }}"),
        "id ... @defer { waits } ... @defer { waits b: id }",
        "id ... @defer { next { id ... @defer { b: id } } }",
        "id ... @defer { items(count: 1) @stream { id waits } }",
    ]);
}

#[test]
fn streams_take_no_more_than_is_counted() {
    check(&[
        &format!("id {STREAM}"),
        &format!("waits {STREAM}"),
        &format!("id a: {STREAM} b: {STREAM}"),
        "id items(count: 3) @stream(initialCount: 1) { next { id } }",
    ]);
}

/// The objects and lists around a part stay as well, and its path is there several times.
#[test]
fn what_is_around_takes_no_more_than_is_counted() {
    let name = "a".repeat(1_000);
    check(&[
        &format!("id next {{ next {{ next {{ id {PART} }} }} }}"),
        &format!("id items(count: 1) {{ id {PART} }}"),
        &format!("id {name}: next {{ id {PART} }}"),
        &format!("id {name}: {STREAM}"),
    ]);
}

#[test]
fn objects_resolved_together_take_no_more_than_is_counted() {
    check(&[
        &format!("batched {STREAM}"),
        &format!("batched {STREAM} {PART}"),
        &format!("id items(count: 1) {{ batched {PART} }}"),
    ]);
}

/// Each of the fragments has a list of the groups, and each group one of the fragments.
#[test]
fn fragments_with_the_same_fields_take_no_more_than_is_counted() {
    const FRAGMENTS: usize = 64;
    // Any two have all but two of these fields together, and each field is a group.
    let fragments = (0..FRAGMENTS).map(|fragment| {
        let fields = (0..FRAGMENTS).filter(|field| *field != fragment);
        let fields: String = fields.map(|field| format!("f{field}: id ")).collect();
        format!("... @defer {{ {fields} }} ")
    });
    let fragments: String = fragments.collect();
    check(&[&format!("id {fragments}")]);
}

/// Objects that are resolved together leave their parts for later all or none.
#[test]
fn parts_of_objects_resolved_together_stay_or_not() {
    let schema = Schema::new(Item { id: 0 }, EmptyMutation, EmptySubscription).unwrap();
    for (count, stays) in [(60_000, true), (150_000, false)] {
        let (told, has) = run(count, &format!("batched {PART}"), |request| {
            Box::pin(schema.execute_stream(request))
        });
        assert_eq!(told, if stays { count } else { 0 });
        assert!(has <= MOST, "{has}");
    }
}
