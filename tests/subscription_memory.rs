// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a subscription takes while it waits for a message. A server has as many of
//! them as clients that listen, for as long as they do.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

#[allow(dead_code, unsafe_code)]
#[path = "support/counting.rs"]
mod counting;

use std::task::{Context, Poll, Waker};

use counting::Start;
use futures_util::{
    Stream, StreamExt,
    stream::{self, BoxStream},
};
use graphql_turbo::{EmptyMutation, Object, Response, Schema, Subscription, Value, dynamic};

struct Query;

#[Object]
impl Query {
    async fn one(&self) -> i32 {
        1
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn numbers(&self) -> impl Stream<Item = i32> {
        stream::iter([1]).chain(stream::pending())
    }
}

fn dynamic_schema() -> dynamic::Schema {
    use dynamic::{
        Field, FieldFuture, Object, Subscription, SubscriptionField, SubscriptionFieldFuture,
        TypeRef,
    };
    let one = Field::new("one", TypeRef::named_nn(TypeRef::INT), |_| {
        FieldFuture::from_value(Some(Value::from(1)))
    });
    let numbers = SubscriptionField::new("numbers", TypeRef::named_nn(TypeRef::INT), |_| {
        SubscriptionFieldFuture::new(async {
            Ok(stream::iter([Ok(Value::from(1))]).chain(stream::pending()))
        })
    });
    dynamic::Schema::build("Query", None, Some("Events"))
        .register(Object::new("Query").field(one))
        .register(Subscription::new("Events").field(numbers))
        .finish()
        .unwrap()
}

/// How many bytes one of many subscriptions takes that had a message and wait for the
/// next.
fn waiting(subscribe: impl Fn() -> BoxStream<'static, Response>) -> i64 {
    const MANY: i64 = 64;
    let wait = || {
        let mut responses = subscribe();
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Some(first)) = responses.poll_next_unpin(&mut cx) else {
            panic!("no message");
        };
        assert_eq!(first.data.to_string(), "{numbers: 1}");
        drop(first);
        assert!(responses.poll_next_unpin(&mut cx).is_pending());
        responses
    };
    // What the first of them sets up is not about it.
    drop(wait());
    let mut all = Vec::with_capacity(MANY as usize);
    let start = Start::now();
    all.extend((0..MANY).map(|_| wait()));
    let kept = start.cost().kept;
    drop(all);
    kept / MANY
}

#[test]
fn a_subscription_that_waits_is_small() {
    let query = "subscription { numbers }";
    let schema = Schema::build(Query, EmptyMutation, Events)
        .finish()
        .unwrap();
    let of_types = waiting(|| schema.execute_stream(query));
    let schema = dynamic_schema();
    let dynamic = waiting(|| schema.execute_stream(query));
    // With the document, which others share if the schema has a cache of them.
    for bytes in [of_types, dynamic] {
        assert!(bytes <= 1360, "{of_types} and {dynamic} bytes");
    }
}
