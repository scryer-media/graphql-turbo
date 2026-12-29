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

    /// Is counted before it waits.
    async fn starts(&self, ctx: &Context<'_>) -> i32 {
        Calls::add(ctx);
        tokio::task::yield_now().await;
        1
    }

    /// Is there after all others.
    async fn late(&self) -> bool {
        turns(20).await;
        true
    }

    #[graphql(guard = "Nobody")]
    async fn guarded(&self, ctx: &Context<'_>) -> String {
        tokio::task::yield_now().await;
        Calls::add(ctx);
        text()
    }
}

/// Refuses nobody, so that a field has more to do than its resolver.
struct Nobody;

impl Guard for Nobody {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}

async fn turns(count: usize) {
    for _ in 0..count {
        tokio::task::yield_now().await;
    }
}

/// The first one of a list is there after all others.
struct Row(usize);

#[Object]
impl Row {
    /// Too short to be noted on its own.
    async fn short(&self, ctx: &Context<'_>) -> String {
        turns(if self.0 == 0 { 20 } else { 1 }).await;
        Calls::add(ctx);
        "x".repeat(200)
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

    /// One item, as often as that.
    async fn same(&self, count: usize) -> Vec<Arc<Item>> {
        vec![Arc::new(items(1).remove(0)); count]
    }

    #[graphql(entity)]
    async fn find_item(&self, id: ID) -> Item {
        let _ = id;
        items(1).remove(0)
    }

    async fn texts(&self, count: usize) -> Vec<String> {
        vec![text(); count]
    }

    async fn numbers(&self, count: i32) -> Vec<i32> {
        (0..count).collect()
    }

    async fn rows(&self, count: usize) -> Vec<Row> {
        (0..count).map(Row).collect()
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
    "{ rows(count: 100) { short } }",
    "{ rows(count: 100) { short again: short __typename } }",
    "{ item { late starts guarded a: guarded waits held } }",
    "{ items(count: 100) { late starts guarded a: guarded called } }",
    r#"{ _entities(representations: [{ __typename: "Item", id: 1 }, { __typename: "Item", id: 2 }]) { ... on Item { held waits } } }"#,
];

/// The same where values are kept until there is what goes before them: in an object, in a
/// list and in a column of a batch. Some are too short to be noted before they are written,
/// and some go into the response more than once.
const KEPT: &[&str] = &[
    "{ item { late waits } }",
    "{ item { late starts a: starts called b: starts } }",
    "{ item { held late a: items(count: 1) { late waits } called } }",
    "{ rows(count: 2) { short } }",
    "{ rows(count: 1) { short } }",
    "{ rows(count: 50) { short a: short } }",
    "{ items(count: 1) { together } }",
    "{ items(count: 2) { together starts late } }",
    "{ items(count: 50) { together starts late waits called held } }",
    "{ items(count: 100) { together: starts a: together late } }",
    "{ items(count: 3) { together items(count: 3) { together late } } }",
    "{ same(count: 30) { together } }",
    "{ same(count: 30) { together starts late waits held } }",
    "{ same(count: 3) { items(count: 2) { together starts } together } }",
];

#[tokio::test]
async fn a_response_is_so_long_only() {
    for query in QUERIES.iter().chain(KEPT) {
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

/// The name of a field is in the text before the field has a value.
#[tokio::test]
async fn names_of_fields_that_wait_count_too() {
    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    let calls = Calls::default();
    let name = "n".repeat(TEXT);
    for query in [
        format!("{{ items(count: 1000) {{ {name}: called starts }} }}"),
        format!("{{ items(count: 1000) {{ {name}: called late }} }}"),
    ] {
        // It is known the second time that the field waits.
        for _ in 0..2 {
            let response = schema.data_and_execute(&query, &calls).await;
            assert_too_large(&response, 10 * TEXT);
            let count = calls.take();
            assert!(count <= 40, "{}: {count}", &query[query.len() - 20..]);
        }
    }

    // Once for each place in the document. The first one tells that the field waits, and
    // then there is no text before the value.
    let places = (0..1000).map(|at| format!("a{at}: item {{ ...F }} "));
    let query = format!(
        "{{ {} }} fragment F on Item {{ {name}: starts }}",
        places.collect::<String>()
    );
    let response = schema.data_and_execute(&query, &calls).await;
    assert_too_large(&response, 10 * TEXT);
    let count = calls.take();
    assert!(count <= 20, "{count}");
}

/// Values that are there before the one that goes first in the text.
#[tokio::test]
async fn values_that_are_kept_count_too() {
    let calls = Calls::default();
    let schema = build().limit_response_bytes(10_000).finish().unwrap();
    let query = "{ rows(count: 1000) { short } }";
    let response = schema.data_and_execute(query, &calls).await;
    assert_too_large(&response, 10_000);
    let count = calls.take();
    assert!(count <= 60, "{count}");

    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    let fields = (0..1000).map(|at| format!("f{at}: guarded "));
    let query = format!("{{ item {{ late {} }} }}", fields.collect::<String>());
    let response = schema.data_and_execute(&query, &calls).await;
    assert_too_large(&response, 10 * TEXT);
    let count = calls.take();
    assert!(count <= 20, "{count}");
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
    use std::{
        sync::Mutex,
        task::{Poll, Waker},
    };

    use futures_util::{future::poll_fn, poll};
    use graphql_turbo::dynamic::{
        Enum, Field, FieldFuture, FieldValue, InputValue, Object, Schema, SchemaBuilder,
        Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef, Union,
    };
    use graphql_turbo::*;

    use super::*;

    /// Holds fields back, and counts those that wait.
    #[derive(Clone)]
    struct Gate {
        /// `None` once it is open.
        waiting: Arc<Mutex<Option<Vec<Waker>>>>,
        live: Arc<AtomicUsize>,
        most: Arc<AtomicUsize>,
    }

    /// One that waits.
    struct Live(Gate);

    impl Gate {
        fn closed() -> Self {
            Self {
                waiting: Arc::new(Mutex::new(Some(Vec::new()))),
                live: Arc::default(),
                most: Arc::default(),
            }
        }

        fn open(&self) {
            let waiting = self.waiting.lock().unwrap().take();
            waiting.into_iter().flatten().for_each(Waker::wake);
        }

        fn enter(&self) -> Live {
            let live = self.live.fetch_add(1, Ordering::Relaxed) + 1;
            self.most.fetch_max(live, Ordering::Relaxed);
            Live(self.clone())
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            self.0.live.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn of(name: &str, ty: TypeRef, value: Value) -> Field {
        Field::new(name, ty, move |_| {
            FieldFuture::from_value(Some(value.clone()))
        })
    }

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
            .key("id")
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
            }))
            .field(Field::new("starts", TypeRef::named(TypeRef::INT), |ctx| {
                FieldFuture::new(async move {
                    Calls::add(ctx.ctx);
                    tokio::task::yield_now().await;
                    Ok(None::<Value>)
                })
            }))
            .field(Field::new(
                "waits",
                TypeRef::named_nn(TypeRef::INT),
                |ctx| {
                    let gate = ctx.data_unchecked::<Gate>();
                    let live = gate.enter();
                    FieldFuture::new(async move {
                        let _live = live;
                        poll_fn(|cx| {
                            let mut waiting = gate.waiting.lock().unwrap();
                            let Some(waiting) = &mut *waiting else {
                                return Poll::Ready(());
                            };
                            waiting.push(cx.waker().clone());
                            Poll::Pending
                        })
                        .await;
                        Ok(Some(Value::from(1)))
                    })
                },
            ))
            .field(of("whole", TypeRef::named_nn(TypeRef::INT), value!(-1234)))
            .field(of("part", TypeRef::named(TypeRef::FLOAT), value!(0.25)))
            .field(of("no", TypeRef::named(TypeRef::BOOLEAN), value!(false)))
            .field(of("yes", TypeRef::named_nn(TypeRef::BOOLEAN), value!(true)))
            .field(of("id", TypeRef::named_nn(TypeRef::ID), value!(123_456)))
            .field(of(
                "quoted",
                TypeRef::named_nn(TypeRef::STRING),
                value!("\"\n\u{1}"),
            ))
            .field(of("null", TypeRef::named(TypeRef::INT), Value::Null))
            .field(of(
                "color",
                TypeRef::named_nn("Color"),
                Value::Enum(Name::new("INFRARED")),
            ))
            .field(of(
                "colors",
                TypeRef::named_list("Color"),
                value!(["INFRARED", null, "INFRARED"]),
            ))
            .field(of(
                "none",
                TypeRef::named_list(TypeRef::INT),
                Value::List(Vec::new()),
            ))
            .field(of(
                "matrix",
                TypeRef::List(Box::new(TypeRef::named_nn_list(TypeRef::INT))),
                value!([[1, 22], [], null, [333]]),
            ))
            .field(Field::new("any", TypeRef::named("Any"), |_| {
                FieldFuture::Value(Some(FieldValue::value(1).with_type("Item")))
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
            .register(Enum::new("Color").item("INFRARED"))
            .register(Union::new("Any").possible_type("Item"))
            .register(query)
            .register(subscription)
            .entity_resolver(|ctx| {
                FieldFuture::new(async move {
                    let count = ctx.args.try_get("representations")?.list()?.len();
                    let item = || FieldValue::value(1).with_type("Item");
                    Ok(Some(FieldValue::list((0..count).map(|_| item()))))
                })
            })
    }

    const MANY_NAMES: &str = "a: __typename b: __typename c: __typename d: __typename";

    /// The limit is as exact as that of a static schema.
    #[tokio::test]
    async fn a_response_is_so_long_only() {
        let entities = r#"{ _entities(representations: [{ __typename: "Item", id: 1 }, { __typename: "Item", id: 2 }]) { __typename ... on Item { id color } } }"#;
        for query in [
            "{ __typename }",
            "{ items(count: 0) { __typename } }",
            "{ items(count: 100) { __typename a: __typename } }",
            "{ items(count: 100) { text starts broken: null } }",
            "{ items(count: 3) { whole part no yes id null color colors none matrix } }",
            "{ items(count: 3) { any { __typename ... on Item { a: id items(count: 2) { color } } } } }",
            // As long as it is written.
            "{ items(count: 3) { quoted } }",
            "subscription { items { quoted } }",
            // What is there before a field that waits.
            "{ items(count: 1) { starts text } }",
            "{ items(count: 50) { starts text whole color matrix a: starts items(count: 2) { starts id } } }",
            "{ __schema { queryType { name } } __type(name: \"Item\") { kind } none: __type(name: \"None\") { kind } }",
            "{ _service { sdl } }",
            entities,
            "subscription { items { __typename color null } }",
        ] {
            let run = |schema: Schema| async move {
                let request = Request::new(query).data(Calls::default());
                schema.execute_stream(request).next().await.unwrap()
            };
            let response = run(build().enable_federation().finish().unwrap()).await;
            assert_eq!(response.errors, [], "{query}");
            let len = serde_json::to_vec(&response).unwrap().len();

            let schema = build().enable_federation().limit_response_bytes(len - 9);
            let same = run(schema.finish().unwrap()).await;
            assert_eq!(same.errors, [], "{query}");
            assert_eq!(same.data, response.data);

            let schema = build().enable_federation().limit_response_bytes(len - 10);
            let response = run(schema.finish().unwrap()).await;
            assert_too_large(&response, len - 10);
        }
    }

    /// Everything counts where it is written, also what no resolver is called for. Until
    /// then only so many fields wait.
    #[tokio::test]
    async fn names_of_types_end_it() {
        let schema = build().limit_response_bytes(1024).limit_waiting(50);
        let schema = schema.finish().unwrap();
        let calls = Calls::default();
        for fields in [
            MANY_NAMES.to_owned(),
            format!("{MANY_NAMES} starts"),
            format!("starts {MANY_NAMES}"),
            "color starts".to_owned(),
            "null starts".to_owned(),
            "matrix starts".to_owned(),
            "items(count: 0) { null } starts".to_owned(),
        ] {
            let query = format!("{{ items(count: 1000) {{ {fields} }} }}");
            let request = Request::new(&query).data(calls.clone());
            assert_too_large(&schema.execute(request).await, 1024);
            let count = calls.take();
            // As one is there, the next one begins.
            assert!(count <= 2 * 50, "{query}: {count}");
        }

        let query = format!("subscription {{ items {{ {MANY_NAMES} e: __typename }} }}");
        let mut events = schema.execute_stream(query);
        for is_too_large in [false, true, false] {
            let event = events.next().await.unwrap();
            assert_eq!(event.errors.len(), usize::from(is_too_large));
        }
    }

    /// A long list of objects with many fields does not have all of them wait at once.
    #[tokio::test]
    async fn so_many_fields_wait_only() {
        const WAITING: usize = 16 * 1024;
        // One more for each object on the way to it.
        const MOST: usize = WAITING + 3;
        let schema = build()
            .limit_selections(usize::MAX)
            .limit_waiting(WAITING)
            .finish()
            .unwrap();
        for (items, fields) in [(300, 100), (20_000, 1), (2, 10_000)] {
            let names = (0..fields).map(|at| format!("f{at}: waits "));
            let names = names.collect::<String>();
            let query = format!("{{ items(count: {items}) {{ {names} }} }}");
            let gate = Gate::closed();
            let request = Request::new(query)
                .data(Calls::default())
                .data(gate.clone());
            let mut run = std::pin::pin!(schema.execute(request));
            assert!(poll!(run.as_mut()).is_pending());
            assert!(gate.live.load(Ordering::Relaxed) > 0);
            gate.open();
            let response = run.await;
            assert_eq!(response.errors, []);
            let most = gate.most.load(Ordering::Relaxed);
            assert!(most <= MOST, "{items} * {fields}: {most}");
            let Value::Object(data) = response.data.into_tree().unwrap() else {
                panic!("an object");
            };
            let Some(Value::List(all)) = data.get("items") else {
                panic!("a list");
            };
            assert_eq!(all.len(), items);
            for item in all {
                let Value::Object(item) = item else {
                    panic!("an object");
                };
                assert!(
                    item.keys()
                        .enumerate()
                        .all(|(at, name)| *name == format!("f{at}"))
                );
                assert_eq!(item.len(), fields);
            }
        }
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
