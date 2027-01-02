// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a subscription takes while it waits for a message. A server has as many of
//! them as clients that listen, for as long as they do.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

#[allow(dead_code, unsafe_code)]
#[path = "support/counting.rs"]
mod counting;
#[cfg(feature = "shared-subscriptions")]
#[allow(dead_code)]
#[path = "support/tasks.rs"]
mod tasks;

use std::task::{Context, Poll, Waker};

use counting::Start;
use futures_util::{
    Stream, StreamExt,
    stream::{self, BoxStream},
};
use graphql_turbo::{
    DocumentCacheOptions, EmptyMutation, Object, Response, Schema, Subscription, Value, dynamic,
};

/// The most bytes of one that has its events for itself. It is 704 with few features and 708
/// with all of them.
const OWN: i64 = 712;
/// The most bytes of one that has them from a hub.
#[cfg(feature = "shared-subscriptions")]
const SHARED: i64 = 808;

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

fn is_waiting(responses: &mut BoxStream<'static, Response>) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    responses.poll_next_unpin(&mut cx).is_pending()
}

/// This many that wait for their first event.
fn opened(
    many: usize,
    subscribe: impl Fn() -> BoxStream<'static, Response>,
) -> Vec<BoxStream<'static, Response>> {
    let wait = || {
        let mut responses = subscribe();
        assert!(is_waiting(&mut responses));
        responses
    };
    let mut all = Vec::with_capacity(many);
    all.extend((0..many).map(|_| wait()));
    all
}

/// Without the document, which they share.
#[test]
fn a_subscriber_with_events_of_its_own_is_small() {
    struct Silent;

    #[Subscription]
    impl Silent {
        async fn numbers(&self) -> impl Stream<Item = i32> {
            stream::pending()
        }
    }

    let schema = Schema::build(Query, EmptyMutation, Silent)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let subscribe = || schema.execute_stream("subscription { numbers }");
    // What the first of them sets up is not about it.
    let _first = opened(1, subscribe);
    let start = Start::now();
    let all = opened(64, subscribe);
    let bytes = start.cost().kept / 64;
    drop(all);
    assert!(bytes <= OWN, "{bytes} bytes");
}

/// Without the document, and with its place in the hub and in its group.
#[cfg(feature = "shared-subscriptions")]
#[test]
fn a_subscriber_of_a_hub_is_small() {
    use graphql_turbo::shared_subscriptions::{Lag, SharedEvents, SharedOptions, SharedStream};
    use tasks::{NoTimer, Tasks};

    struct Number(i32);

    #[Object]
    impl Number {
        async fn value(&self) -> i32 {
            self.0
        }
    }

    struct Shared(SharedEvents<Number>);

    #[Subscription]
    impl Shared {
        #[graphql(shared)]
        async fn numbers(&self) -> SharedStream<Number> {
            self.0.subscribe()
        }
    }

    let hub = SharedEvents::new(Tasks, NoTimer, SharedOptions::new(1, Lag::Skip));
    let schema = Schema::build(Query, EmptyMutation, Shared(hub.clone()))
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let subscribe = || {
        schema
            .execute_stream("subscription { numbers { value } }")
            .boxed()
    };
    // What the first of them sets up is not about it.
    let _first = opened(1, subscribe);
    // So many that what a thread keeps for the next futures is little for each.
    const MANY: usize = 4096;
    let (answered, in_event, waiting) = (Start::now(), Start::now(), Start::now());
    let mut all = opened(MANY, subscribe);
    let bytes = waiting.cost().kept / MANY as i64;
    assert!(bytes <= SHARED, "{bytes} bytes");

    // All of them wait for the answer at the same time, and need no memory of their own for it.
    hub.send(Number(7)).unwrap();
    assert!(all.iter_mut().all(is_waiting));
    let bytes = in_event.cost().kept / MANY as i64;
    assert!(bytes <= SHARED + 32, "{bytes} bytes in an event");
    assert!(Tasks::run());
    for responses in &mut all {
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Some(response)) = responses.poll_next_unpin(&mut cx) else {
            panic!("no answer");
        };
        assert_eq!(
            serde_json::to_string(&response.data).unwrap(),
            r#"{"numbers":{"value":7}}"#
        );
    }
    assert!(all.iter_mut().all(is_waiting));
    let bytes = answered.cost().kept / MANY as i64;
    assert!(bytes <= SHARED, "{bytes} bytes after an event");
}
