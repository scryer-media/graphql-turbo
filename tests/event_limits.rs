// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an event of a subscription may use up, whatever the ones before it did.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::stream::{self, BoxStream, Stream, StreamExt};
use graphql_turbo::*;

/// How many items each event has.
struct Events(Vec<usize>);

/// How many resolvers wait, and the most that did.
#[derive(Clone, Default)]
struct Live(Arc<(AtomicUsize, AtomicUsize)>);

struct One(Live);

impl Live {
    async fn wait(self) {
        let live = self.0.0.fetch_add(1, Ordering::Relaxed) + 1;
        self.0.1.fetch_max(live, Ordering::Relaxed);
        let _one = One(self);
        tokio::task::yield_now().await;
    }

    fn take_most(&self) -> usize {
        self.0.1.swap(0, Ordering::Relaxed)
    }
}

impl Drop for One {
    fn drop(&mut self) {
        self.0.0.0.fetch_sub(1, Ordering::Relaxed);
    }
}

const TEXT: usize = 1000;

fn text() -> String {
    "x".repeat(TEXT)
}

struct Query;

#[Object]
impl Query {
    async fn item(&self) -> Item {
        Item
    }
}

#[derive(Clone, Copy)]
struct Item;

#[Object]
impl Item {
    async fn text(&self) -> String {
        text()
    }

    async fn broken(&self) -> Option<Result<i32>> {
        Some(Err("no".into()))
    }

    async fn sum(&self, of: Vec<i32>) -> Option<i32> {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        Some(of.iter().sum())
    }

    async fn looks(&self, ctx: &Context<'_>) -> Option<Item> {
        assert_eq!(ctx.field().selection_set().count(), 1000);
        None
    }

    async fn waits(&self, ctx: &Context<'_>) -> String {
        ctx.data_unchecked::<Live>().clone().wait().await;
        text()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn items(&self, ctx: &Context<'_>) -> impl Stream<Item = Vec<Item>> {
        let events = ctx.data_unchecked::<Events>().0.clone();
        stream::iter(events).map(|count| vec![Item; count])
    }
}

#[cfg(feature = "dynamic-schema")]
fn dynamic_schema() -> dynamic::SchemaBuilder {
    use graphql_turbo::dynamic::*;

    let item = Object::new("Item")
        .field(Field::new(
            "text",
            TypeRef::named_nn(TypeRef::STRING),
            |_| FieldFuture::from_value(Some(Value::from(text()))),
        ))
        .field(Field::new("broken", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Err::<Option<Value>, _>(Error::new("no")) })
        }))
        .field(
            Field::new("sum", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    tokio::task::yield_now().await;
                    let of = ctx.args.try_get("of")?.list()?;
                    let sum: i64 = of.iter().map(|n| n.i64().unwrap()).sum();
                    Ok(Some(Value::from(sum)))
                })
            })
            .argument(InputValue::new(
                "of",
                TypeRef::named_nn_list_nn(TypeRef::INT),
            )),
        )
        .field(Field::new("looks", TypeRef::named("Item"), |ctx| {
            assert_eq!(ctx.field().selection_set().count(), 1000);
            FieldFuture::Value(None)
        }))
        .field(Field::new(
            "waits",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                FieldFuture::new(async move {
                    ctx.data_unchecked::<Live>().clone().wait().await;
                    Ok(Some(Value::from(text())))
                })
            },
        ));
    let query = Object::new("Query").field(Field::new("item", TypeRef::named_nn("Item"), |_| {
        FieldFuture::Value(Some(FieldValue::value(1)))
    }));
    let subscription = dynamic::Subscription::new("Subscription").field(SubscriptionField::new(
        "items",
        TypeRef::named_nn_list_nn("Item"),
        |ctx| {
            SubscriptionFieldFuture::new(async move {
                let events = ctx.data_unchecked::<Events>().0.clone();
                Ok(stream::iter(events)
                    .map(|count| Ok(FieldValue::list((0..count).map(|_| FieldValue::value(1))))))
            })
        },
    ));
    Schema::build("Query", None, Some("Subscription"))
        .register(item)
        .register(query)
        .register(subscription)
}

/// The events of a schema that is made at compile time and of one that is made at run time,
/// both with the same limits.
macro_rules! streams {
    ($request:expr $(, $limit:ident($most:expr))*) => {{
        let schema = Schema::build(Query, EmptyMutation, Subscription)$(.$limit($most))*;
        let schema = schema.finish().unwrap();
        #[allow(unused_mut)]
        let mut all: Vec<BoxStream<'static, Response>> =
            vec![schema.execute_stream($request).boxed()];
        #[cfg(feature = "dynamic-schema")]
        {
            let schema = dynamic_schema()$(.$limit($most))*.finish().unwrap();
            all.push(schema.execute_stream($request).boxed());
        }
        all
    }};
}

/// Only the second event is refused, for this. The others would be if they counted what
/// the one before them used up, and so would the last one with those that were not refused.
async fn only_the_second_fails(streams: Vec<BoxStream<'static, Response>>, code: ErrorCode) {
    for events in streams {
        let events: Vec<_> = events.collect().await;
        let codes = events.iter().map(|event| {
            let mut codes = event.errors.iter().filter_map(|err| err.code);
            codes.next()
        });
        assert_eq!(codes.collect::<Vec<_>>(), [None, Some(code), None, None]);
    }
}

#[tokio::test]
async fn an_event_may_be_as_long_as_the_first() {
    let request =
        || Request::new("subscription { items { text } }").data(Events(vec![6, 20, 6, 6]));
    let streams = streams!(request(), limit_response_bytes(10 * TEXT));
    only_the_second_fails(streams, ErrorCode::ResponseTooLarge).await;
}

#[tokio::test]
async fn an_event_may_have_as_many_errors_as_the_first() {
    let request =
        || Request::new("subscription { items { broken } }").data(Events(vec![6, 20, 6, 6]));
    let streams = streams!(request(), limit_execution_errors(10));
    only_the_second_fails(streams, ErrorCode::TooManyExecutionErrors).await;
    // They are reported with their own event.
    for events in streams!(request(), limit_execution_errors(10)) {
        let errors = events.map(|event| event.errors.len());
        assert_eq!(errors.collect::<Vec<_>>().await, [6, 11, 6, 6]);
    }
}

#[tokio::test]
async fn an_event_may_look_at_as_many_selections_as_the_first() {
    let fields = (0..1000).map(|at| format!("f{at}: __typename "));
    let query = format!(
        "subscription {{ items {{ looks {{ {} }} }} }}",
        fields.collect::<String>()
    );
    // About 2^20 of them do not count.
    let request = || Request::new(&query).data(Events(vec![1000, 2000, 1000, 1000]));
    let streams = streams!(request(), limit_response_bytes(500_000));
    only_the_second_fails(streams, ErrorCode::TooManyLookaheadSelections).await;
}

const SUM: &str = "subscription($of: [Int!]!) { items { sum(of: $of) } }";

fn sum(events: Vec<usize>) -> Request {
    let variables = Variables::from_value(value!({ "of": (vec![1; 1000]) }));
    Request::new(SUM).variables(variables).data(Events(events))
}

#[tokio::test]
async fn an_event_may_read_as_many_values_as_the_first() {
    let request = || sum(vec![6, 20, 6, 6]);
    let streams = streams!(request(), limit_input_values(9_000));
    only_the_second_fails(streams, ErrorCode::TooManyInputValues).await;
}

/// What the request has itself may be read beyond the limit, by each event anew.
#[tokio::test]
async fn an_event_may_read_what_the_request_has() {
    for events in streams!(sum(vec![1, 2, 1, 1]), limit_input_values(0)) {
        let errors = events.map(|event| event.errors.len());
        assert_eq!(errors.collect::<Vec<_>>().await, [0, 1, 0, 0]);
    }
}

/// What waits counts for as long as it does, and no event starts with that of another one:
/// also not if the other one ended while something in it still waited.
#[tokio::test]
async fn an_event_may_have_as_much_wait_as_the_first() {
    let live = Live::default();
    let request = || {
        Request::new("subscription { items { waits } }")
            .data(Events(vec![8, 80, 8]))
            .data(live.clone())
    };
    for mut events in streams!(request(), limit_waiting(8), limit_response_bytes(10 * TEXT)) {
        let mut most = Vec::new();
        while let Some(event) = events.next().await {
            most.push((event.errors.len(), live.take_most()));
        }
        assert_eq!(most, [(0, 8), (1, 8), (0, 8)]);
    }
}
