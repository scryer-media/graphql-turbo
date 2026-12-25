// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A response does not grow without an end.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

/// How many resolvers ran.
#[derive(Clone, Default)]
struct Calls(Arc<AtomicUsize>);

impl Calls {
    fn add(ctx: &Context<'_>) {
        ctx.data_unchecked::<Self>()
            .0
            .fetch_add(1, Ordering::Relaxed);
    }

    fn take(&self) -> usize {
        self.0.swap(0, Ordering::Relaxed)
    }
}

const TEXT: usize = 10_000;

/// Its fields take one of the ways a field is resolved in each.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Item {
    held: String,
    held_again: String,
}

fn text() -> String {
    "x".repeat(TEXT)
}

fn items(count: usize) -> Vec<Item> {
    (0..count)
        .map(|_| Item {
            held: text(),
            held_again: text(),
        })
        .collect()
}

#[ComplexObject]
impl Item {
    fn called(&self, ctx: &Context<'_>) -> String {
        Calls::add(ctx);
        text()
    }

    async fn waits(&self, ctx: &Context<'_>) -> String {
        tokio::task::yield_now().await;
        Calls::add(ctx);
        text()
    }

    #[graphql(batch)]
    async fn together(items: &[&Self], ctx: &Context<'_>) -> Vec<String> {
        Calls::add(ctx);
        vec![text(); items.len()]
    }

    async fn items(&self, ctx: &Context<'_>, count: usize) -> Vec<Item> {
        Calls::add(ctx);
        items(count)
    }

    async fn broken(&self, ctx: &Context<'_>) -> Result<Option<i32>> {
        Calls::add(ctx);
        Err(text().into())
    }
}

struct Query;

#[Object]
impl Query {
    async fn items(&self, count: usize) -> Vec<Item> {
        items(count)
    }

    async fn item(&self) -> Item {
        items(1).remove(0)
    }

    async fn texts(&self, count: usize) -> Vec<String> {
        vec![text(); count]
    }

    async fn numbers(&self, count: i32) -> Vec<i32> {
        (0..count).collect()
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn change(&self, ctx: &Context<'_>) -> String {
        Calls::add(ctx);
        text()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn items(&self) -> impl Stream<Item = Vec<Item>> {
        stream::iter([1, 20, 1]).map(items)
    }
}

fn build() -> SchemaBuilder<Query, Mutation, Subscription> {
    Schema::build(Query, Mutation, Subscription)
}

#[track_caller]
fn assert_too_large(response: &Response, limit: usize) {
    let error = response.errors.first().expect("an error");
    assert_eq!(error.code, Some(ErrorCode::ResponseTooLarge), "{error:?}");
    assert_eq!(
        error.extensions().get("limit"),
        Some(&Value::from(limit)),
        "{error:?}"
    );
    assert_eq!(response.data, Value::Null);
    assert!(response.errors.len() <= 11);
}

const QUERIES: &[&str] = &[
    "{ items(count: 100) { held } }",
    "{ items(count: 100) { called } }",
    "{ items(count: 100) { waits } }",
    "{ items(count: 100) { together } }",
    "{ items(count: 100) { held called waits together } }",
    "{ items(count: 3) { items(count: 30) { held waits } } }",
    "{ items(count: 3) { items(count: 30) { together held } } }",
    "{ item { items(count: 100) { waits } } a: item { items(count: 100) { called } } }",
    "{ texts(count: 100) }",
    "{ a: texts(count: 50) b: texts(count: 50) }",
    "{ numbers(count: 100000) }",
];

#[tokio::test]
async fn a_response_is_so_long_only() {
    for query in QUERIES {
        let response = build()
            .finish()
            .unwrap()
            .data_and_execute(query, &Calls::default())
            .await;
        assert_eq!(response.errors, []);
        let len = serde_json::to_vec(&response).unwrap().len();

        // `{"data":` and `}` are not counted.
        let schema = build().limit_response_bytes(len - 9).finish().unwrap();
        let same = schema.data_and_execute(query, &Calls::default()).await;
        assert_eq!(same.errors, [], "{query}");
        assert_eq!(same.data, response.data);

        let schema = build().limit_response_bytes(len - 10).finish().unwrap();
        let response = schema.data_and_execute(query, &Calls::default()).await;
        assert_too_large(&response, len - 10);
        assert!(response.is_request_error());
        let json = serde_json::to_value(&response).unwrap();
        assert!(json.get("data").is_none(), "{json}");
    }
}

/// What a schema answers about itself is kept, and counts each time.
#[tokio::test]
async fn an_answer_that_is_kept_counts_too() {
    let query = "{ __schema { types { name kind } } }";
    let response = build().finish().unwrap().execute(query).await;
    let len = serde_json::to_vec(&response).unwrap().len();
    for (limit, is_enough) in [(len - 9, true), (len - 10, false)] {
        let schema = build().limit_response_bytes(limit).finish().unwrap();
        for _ in 0..4 {
            let response = schema.execute(query).await;
            if is_enough {
                assert_eq!(response.errors, []);
            } else {
                assert_too_large(&response, limit);
            }
        }
    }
}

trait Run {
    async fn data_and_execute(&self, query: &str, calls: &Calls) -> Response;
}

impl<Q, M, S> Run for Schema<Q, M, S>
where
    Q: ObjectType + 'static,
    M: ObjectType + 'static,
    S: SubscriptionType + 'static,
{
    async fn data_and_execute(&self, query: &str, calls: &Calls) -> Response {
        self.execute(Request::new(query).data(calls.clone())).await
    }
}

/// Nothing more is resolved once the response is too long.
#[tokio::test]
async fn the_work_ends_with_the_limit() {
    // About ten texts.
    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    let calls = Calls::default();
    for (query, most) in [
        ("{ items(count: 1000) { called } }", 20),
        // They all wait, and are ready at the same time.
        ("{ items(count: 1000) { waits } }", 20),
        ("{ items(count: 1000) { items(count: 20) { held } } }", 20),
        ("{ items(count: 1000) { items(count: 20) { called } } }", 40),
        (
            "{ items(count: 1000) { items(count: 1) { held } together } }",
            20,
        ),
        ("{ items(count: 1000) { broken } }", 20),
        ("{ items(count: 1000) { broken together } }", 20),
        (
            "mutation { a: change b: change c: change d: change e: change f: change g: change h: change i: change j: change k: change l: change m: change n: change o: change p: change q: change r: change s: change t: change u: change v: change w: change x: change y: change z: change }",
            20,
        ),
    ] {
        let response = schema.data_and_execute(query, &calls).await;
        assert_too_large(&response, 10 * TEXT);
        let count = calls.take();
        assert!(count <= most, "{query}: {count}");
    }
}

/// An object with many fields does not grow without an end either.
#[tokio::test]
async fn one_object_ends_with_the_limit() {
    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    let calls = Calls::default();
    for name in ["held", "called", "waits"] {
        let fields = (0..1000).map(|at| format!("f{at}: {name} "));
        let query = format!("{{ item {{ {} }} }}", fields.collect::<String>());
        let response = schema.data_and_execute(&query, &calls).await;
        assert_too_large(&response, 10 * TEXT);
        let count = calls.take();
        assert!(count <= 40, "{name}: {count}");
    }
}

#[tokio::test]
async fn the_requests_of_a_batch_are_so_long_only() {
    let schema = build().limit_response_bytes(25 * TEXT).finish().unwrap();
    let calls = Calls::default();
    let batch = BatchRequest::Batch(
        (0..4)
            .map(|_| Request::new("{ items(count: 10) { called } }").data(calls.clone()))
            .collect(),
    );
    let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
        panic!("one response");
    };
    assert_eq!(responses[0].errors, []);
    assert_eq!(responses[1].errors, []);
    assert_too_large(&responses[2], 25 * TEXT);
    assert_too_large(&responses[3], 25 * TEXT);
}

#[tokio::test]
async fn an_event_that_is_too_long_does_not_end_the_stream() {
    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    let mut events = schema.execute_stream("subscription { items { held } }");
    for is_too_large in [false, true, false] {
        let event = events.next().await.unwrap();
        assert!(!event.is_request_error());
        if is_too_large {
            assert_too_large(&event, 10 * TEXT);
        } else {
            assert_eq!(event.errors, []);
        }
    }
    assert!(events.next().await.is_none());
}

/// All fields fail, and nothing is resolved once there are too many errors.
#[tokio::test]
async fn the_work_ends_with_too_many_errors() {
    let schema = build().limit_execution_errors(10).finish().unwrap();
    let calls = Calls::default();
    for query in [
        "{ items(count: 1000) { broken } }",
        "{ items(count: 1000) { items(count: 1) { broken } } }",
        "{ items(count: 1000) { broken together } }",
    ] {
        let response = schema.data_and_execute(query, &calls).await;
        assert!(response.is_request_error());
        let codes = response.errors.iter().map(|err| err.code);
        assert_eq!(
            codes.collect::<Vec<_>>(),
            std::iter::once(Some(ErrorCode::TooManyExecutionErrors))
                .chain(std::iter::repeat_n(None, 10))
                .collect::<Vec<_>>()
        );
        let count = calls.take();
        assert!(count <= 30, "{query}: {count}");
    }
}

/// The same for schemas that are made at run time.
#[cfg(feature = "dynamic-schema")]
mod dynamic {
    use graphql_turbo::dynamic::{
        Field, FieldFuture, FieldValue, InputValue, Object, Schema, SchemaBuilder, Subscription,
        SubscriptionField, SubscriptionFieldFuture, TypeRef,
    };
    use graphql_turbo::*;

    use super::*;

    fn build() -> SchemaBuilder {
        let items = |list: TypeRef| {
            Field::new("items", list, |ctx| {
                FieldFuture::new(async move {
                    let count = ctx.args.try_get("count")?.u64()?;
                    Ok(Some(FieldValue::list(
                        (0..count).map(|_| FieldValue::value(1)),
                    )))
                })
            })
            .argument(InputValue::new("count", TypeRef::named_nn(TypeRef::INT)))
        };
        let item = Object::new("Item")
            .field(items(TypeRef::named_nn_list_nn("Item")))
            .field(Field::new(
                "text",
                TypeRef::named_nn(TypeRef::STRING),
                |ctx| {
                    FieldFuture::new(async move {
                        Calls::add(ctx.ctx);
                        Ok(Some(Value::from(text())))
                    })
                },
            ))
            .field(Field::new("broken", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    Calls::add(ctx.ctx);
                    Err::<Option<Value>, _>("no".into())
                })
            }));
        let query = Object::new("Query").field(items(TypeRef::named_nn_list_nn("Item")));
        let subscription = Subscription::new("Subscription").field(SubscriptionField::new(
            "items",
            TypeRef::named_nn_list_nn("Item"),
            |_| {
                SubscriptionFieldFuture::new(async {
                    Ok(stream::iter([1, 20, 1]).map(|count| {
                        Ok(FieldValue::list((0..count).map(|_| FieldValue::value(1))))
                    }))
                })
            },
        ));
        Schema::build("Query", None, Some("Subscription"))
            .register(item)
            .register(query)
            .register(subscription)
    }

    #[tokio::test]
    async fn the_work_ends_with_the_limit() {
        let calls = Calls::default();
        let run = |schema: &Schema, query: &str| {
            let request = Request::new(query).data(calls.clone());
            let schema = schema.clone();
            async move { schema.execute(request).await }
        };
        let query = "{ items(count: 100) { text } }";
        let len = 100 * (TEXT + 2);
        let schema = build().limit_response_bytes(len + 2_000).finish().unwrap();
        let response = run(&schema, query).await;
        assert_eq!(response.errors, []);

        let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
        calls.take();
        for query in [
            query,
            "{ items(count: 1000) { items(count: 1) { text } } }",
            "{ a: items(count: 1000) { text } b: items(count: 1000) { text } }",
        ] {
            let response = run(&schema, query).await;
            assert_too_large(&response, 10 * TEXT);
            assert!(response.is_request_error());
            let count = calls.take();
            assert!(count <= 20, "{query}: {count}");
        }

        let schema = build().limit_execution_errors(10).finish().unwrap();
        let response = run(&schema, "{ items(count: 1000) { broken } }").await;
        assert!(response.is_request_error());
        assert_eq!(
            response.errors[0].code,
            Some(ErrorCode::TooManyExecutionErrors)
        );
        assert_eq!(response.errors.len(), 11);
        assert_eq!(calls.take(), 11);
    }

    #[tokio::test]
    async fn an_event_that_is_too_long_does_not_end_the_stream() {
        let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
        let request = Request::new("subscription { items { text } }").data(Calls::default());
        let mut events = schema.execute_stream(request);
        for is_too_large in [false, true, false] {
            let event = events.next().await.unwrap();
            assert!(!event.is_request_error());
            if is_too_large {
                assert_too_large(&event, 10 * TEXT);
            } else {
                assert_eq!(event.errors, []);
            }
        }
        assert!(events.next().await.is_none());
    }
}
