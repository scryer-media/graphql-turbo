// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A guard that refuses keeps the resolver from running, whatever kind of field
//! it is on. The resolvers here count their calls: an error in the response is
//! not enough, since the resolver could have run before it.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::stream::{Stream, StreamExt};
use graphql_turbo::*;

/// How often a resolver ran.
#[derive(Clone, Default)]
struct Ran(Arc<AtomicUsize>);

impl Ran {
    fn now(&self) -> i32 {
        self.0.fetch_add(1, Ordering::SeqCst);
        1
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Whether the guards let anyone through.
struct Open(bool);

/// Refuses, at once or after it had to wait.
struct Door {
    waits: bool,
}

impl Guard for Door {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        if self.waits {
            tokio::task::yield_now().await;
        }
        if ctx.data_unchecked::<Open>().0 {
            Ok(())
        } else {
            Err("closed".into())
        }
    }
}

const NOW: Door = Door { waits: false };
const LATER: Door = Door { waits: true };

#[derive(Clone)]
struct Thing(Ran);

#[Object]
impl Thing {
    #[graphql(guard = "NOW")]
    fn plain(&self) -> i32 {
        self.0.now()
    }

    #[graphql(guard = "LATER")]
    fn plain_after_wait(&self) -> i32 {
        self.0.now()
    }

    #[graphql(guard = "NOW")]
    async fn waiting(&self) -> i32 {
        tokio::task::yield_now().await;
        self.0.now()
    }

    #[graphql(guard = "LATER")]
    async fn waiting_after_wait(&self) -> i32 {
        tokio::task::yield_now().await;
        self.0.now()
    }

    #[graphql(guard = "NOW")]
    fn fallible(&self) -> Result<i32> {
        Ok(self.0.now())
    }

    #[graphql(guard = "NOW")]
    async fn waiting_fallible(&self) -> Result<i32> {
        tokio::task::yield_now().await;
        Ok(self.0.now())
    }

    #[graphql(guard = "NOW")]
    async fn nullable(&self) -> Option<i32> {
        Some(self.0.now())
    }

    #[graphql(guard = "NOW")]
    async fn with_argument(&self, more: i32) -> i32 {
        self.0.now() + more
    }

    #[graphql(guard = "NOW")]
    async fn list(&self) -> Vec<i32> {
        vec![self.0.now()]
    }

    #[graphql(guard = "NOW")]
    async fn object(&self) -> Other {
        self.0.now();
        Other { number: 1 }
    }
}

#[derive(SimpleObject, Clone)]
struct Other {
    number: i32,
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Item {
    #[graphql(skip)]
    ran: Ran,
    #[graphql(guard = "NOW")]
    kept: i32,
}

#[ComplexObject]
impl Item {
    #[graphql(guard = "NOW")]
    async fn complex(&self) -> i32 {
        self.ran.now()
    }

    #[graphql(guard = "NOW", batch)]
    async fn batched(items: &[&Self]) -> Vec<i32> {
        items.iter().map(|item| item.ran.now()).collect()
    }

    #[graphql(guard = "LATER", batch)]
    async fn batched_after_wait(items: &[&Self]) -> Vec<i32> {
        items.iter().map(|item| item.ran.now()).collect()
    }
}

#[derive(Interface)]
#[graphql(
    field(name = "waiting", ty = "i32"),
    field(name = "waiting_after_wait", ty = "i32")
)]
enum Node {
    Thing(Thing),
}

#[derive(Union)]
enum Any {
    Thing(Thing),
}

struct First(Ran);

#[Object]
impl First {
    #[graphql(guard = "NOW")]
    async fn merged_first(&self) -> i32 {
        self.0.now()
    }
}

struct Second(Ran);

#[Object]
impl Second {
    #[graphql(guard = "NOW")]
    fn merged_second(&self) -> i32 {
        self.0.now()
    }

    #[graphql(flatten)]
    fn flat(&self) -> Flat {
        Flat(self.0.clone())
    }
}

/// Flattened behind a guard: its own field has none.
struct Behind(Ran);

#[Object]
impl Behind {
    async fn behind(&self) -> i32 {
        self.0.now()
    }
}

struct BehindGuard(Ran);

#[Object]
impl BehindGuard {
    async fn open(&self) -> i32 {
        0
    }

    #[graphql(flatten, guard = "NOW")]
    async fn flat(&self) -> Behind {
        self.0.now();
        Behind(self.0.clone())
    }
}

#[derive(SimpleObject)]
struct HeldBehindGuard {
    #[graphql(flatten, guard = "LATER")]
    flat: Behind,
}

struct Flat(Ran);

#[Object]
impl Flat {
    #[graphql(guard = "NOW")]
    async fn flattened(&self) -> i32 {
        self.0.now()
    }
}

#[derive(MergedObject)]
struct Merged(First, Second);

struct Query(Ran);

#[Object]
impl Query {
    async fn thing(&self) -> Thing {
        Thing(self.0.clone())
    }

    async fn item(&self) -> Item {
        Item {
            ran: self.0.clone(),
            kept: 1,
        }
    }

    async fn items(&self) -> Vec<Item> {
        vec![
            Item {
                ran: self.0.clone(),
                kept: 1,
            };
            4
        ]
    }

    async fn node(&self) -> Node {
        Thing(self.0.clone()).into()
    }

    async fn any(&self) -> Any {
        Thing(self.0.clone()).into()
    }

    async fn merged(&self) -> Merged {
        Merged(First(self.0.clone()), Second(self.0.clone()))
    }

    async fn behind_guard(&self) -> BehindGuard {
        BehindGuard(self.0.clone())
    }

    async fn held_behind_guard(&self) -> HeldBehindGuard {
        HeldBehindGuard {
            flat: Behind(self.0.clone()),
        }
    }

    #[graphql(entity, guard = "NOW")]
    async fn find_by_id(&self, id: i32) -> Entity {
        Entity {
            id: id + self.0.now(),
        }
    }
}

#[derive(SimpleObject)]
struct Entity {
    id: i32,
}

struct Mutation(Ran);

#[Object]
impl Mutation {
    #[graphql(guard = "NOW")]
    async fn change(&self) -> i32 {
        self.0.now()
    }

    #[graphql(guard = "LATER")]
    fn change_after_wait(&self) -> i32 {
        self.0.now()
    }
}

struct Subscription(Ran);

#[Subscription]
impl Subscription {
    #[graphql(guard = "NOW")]
    async fn ticks(&self) -> impl Stream<Item = i32> {
        futures_util::stream::iter([self.0.now()])
    }

    #[graphql(guard = "LATER")]
    async fn ticks_after_wait(&self) -> Result<impl Stream<Item = i32>> {
        Ok(futures_util::stream::iter([self.0.now()]))
    }

    #[graphql(guard = "Below(most)")]
    async fn ticks_below(
        &self,
        #[graphql(validator(minimum = 1))] first: i32,
        most: i32,
    ) -> impl Stream<Item = i32> {
        self.0.now();
        futures_util::stream::iter([first, most])
    }
}

/// Refuses a number from ten on.
struct Below(i32);

impl Guard for Below {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        if self.0 < 10 {
            Ok(())
        } else {
            Err("too many".into())
        }
    }
}

fn schema(open: bool) -> (Schema<Query, Mutation, Subscription>, Ran) {
    let ran = Ran::default();
    let schema = Schema::build(
        Query(ran.clone()),
        Mutation(ran.clone()),
        Subscription(ran.clone()),
    )
    .data(Open(open))
    .finish()
    .unwrap();
    (schema, ran)
}

const FIELDS: &[&str] = &[
    "{ thing { plain } }",
    "{ thing { plainAfterWait } }",
    "{ thing { waiting } }",
    "{ thing { waitingAfterWait } }",
    "{ thing { fallible } }",
    "{ thing { waitingFallible } }",
    "{ thing { nullable } }",
    "{ thing { withArgument(more: 1) } }",
    "{ thing { list } }",
    "{ thing { object { number } } }",
    "{ item { complex } }",
    "{ item { batched } }",
    "{ items { complex } }",
    "{ items { batched } }",
    "{ items { batchedAfterWait } }",
    "{ node { waitingAfterWait } }",
    "{ node { waiting } }",
    "{ node { ... on Thing { list } } }",
    "{ any { ... on Thing { plain waiting } } }",
    "{ merged { mergedFirst } }",
    "{ merged { mergedSecond } }",
    "{ merged { flattened } }",
    "{ behindGuard { behind } }",
    "{ heldBehindGuard { behind } }",
    r#"{ _entities(representations: [{ __typename: "Entity", id: 1 }]) { ... on Entity { id } } }"#,
    "mutation { change }",
    "mutation { changeAfterWait }",
];

#[tokio::test]
async fn a_refusal_keeps_the_resolver_from_running() {
    for query in FIELDS {
        let (schema, ran) = schema(false);
        let response = schema.execute(*query).await;
        assert!(!response.errors.is_empty(), "{query}: no error");
        for error in &response.errors {
            assert_eq!(error.message, "closed", "{query}");
        }
        assert_eq!(ran.count(), 0, "{query}: the resolver ran");
    }
}

/// The fields count their calls at all.
#[tokio::test]
async fn a_guard_that_agrees_lets_the_resolver_run() {
    for query in FIELDS {
        let (schema, ran) = schema(true);
        let response = schema.execute(*query).await;
        assert_eq!(response.errors, [], "{query}");
        assert!(ran.count() > 0, "{query}: the resolver did not run");
    }
}

#[tokio::test]
async fn a_field_without_a_resolver_is_guarded() {
    let (closed, _) = schema(false);
    let response = closed.execute("{ item { kept } }").await;
    assert_eq!(response.errors[0].message, "closed");
    assert_eq!(response.data, Value::Null);
    let (open, _) = schema(true);
    assert_eq!(
        open.execute("{ item { kept } }").await.data,
        value!({ "item": { "kept": 1 } })
    );
}

#[tokio::test]
async fn a_refusal_keeps_a_subscription_from_starting() {
    for query in ["subscription { ticks }", "subscription { ticksAfterWait }"] {
        let (closed, ran) = schema(false);
        let responses: Vec<_> = closed.execute_stream(query).collect().await;
        assert_eq!(responses.len(), 1, "{query}");
        assert_eq!(responses[0].errors[0].message, "closed", "{query}");
        assert_eq!(ran.count(), 0, "{query}: the resolver ran");

        let (open, ran) = schema(true);
        let responses: Vec<_> = open.execute_stream(query).collect().await;
        assert!(responses[0].errors.is_empty(), "{query}");
        assert_eq!(ran.count(), 1, "{query}");
    }
}

/// The guard is given the argument that it asks for. The others are read after it.
#[tokio::test]
async fn the_guard_of_a_subscription_may_ask_for_an_argument() {
    for (query, message) in [
        (
            "subscription { ticksBelow(first: 0, most: 10) }",
            "too many",
        ),
        (
            "subscription { ticksBelow(first: 0, most: 9) }",
            "Failed to parse \"Int\": the value is 0, must be greater than or equal to 1",
        ),
    ] {
        let (schema, ran) = schema(true);
        let responses: Vec<_> = schema.execute_stream(query).collect().await;
        assert_eq!(responses.len(), 1, "{query}");
        assert_eq!(responses[0].errors[0].message, message, "{query}");
        assert_eq!(ran.count(), 0, "{query}: the resolver ran");
    }
    let (schema, _) = schema(true);
    let query = "subscription { ticksBelow(first: 1, most: 9) }";
    let responses: Vec<_> = schema.execute_stream(query).collect().await;
    let data: Vec<_> = responses.into_iter().map(|it| it.data).collect();
    assert_eq!(
        data,
        [value!({ "ticksBelow": 1 }), value!({ "ticksBelow": 9 })]
    );
}

/// The limits are checked before anything runs.
#[tokio::test]
async fn a_limit_keeps_the_resolver_from_running() {
    let ran = Ran::default();
    let build =
        || Schema::build(Query(ran.clone()), EmptyMutation, EmptySubscription).data(Open(true));
    for schema in [
        build().limit_complexity(1).finish().unwrap(),
        build().limit_depth(1).finish().unwrap(),
    ] {
        for query in FIELDS.iter().filter(|query| !query.starts_with("mutation")) {
            let response = schema.execute(*query).await;
            assert_eq!(response.errors.len(), 1, "{query}");
            assert_eq!(ran.count(), 0, "{query}: the resolver ran");
        }
    }
}

/// The resolvers of a dynamic schema have no guards. Its limits hold.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_limit_keeps_a_dynamic_resolver_from_running() {
    use graphql_turbo::dynamic::{Field, FieldFuture, Object, Schema, TypeRef};

    let ran = Ran::default();
    let build = || {
        let count = ran.clone();
        let query = Object::new("Query")
            .field(Field::new("query", TypeRef::named_nn("Query"), {
                let count = count.clone();
                move |_| {
                    count.now();
                    FieldFuture::from_value(Some(Value::Null))
                }
            }))
            .field(Field::new(
                "value",
                TypeRef::named(TypeRef::INT),
                move |_| FieldFuture::from_value(Some(Value::from(count.now()))),
            ));
        Schema::build("Query", None, None).register(query)
    };
    for schema in [
        build().limit_complexity(1).finish().unwrap(),
        build().limit_depth(1).finish().unwrap(),
    ] {
        let response = schema.execute("{ query { value } }").await;
        assert_eq!(response.errors.len(), 1);
        assert_eq!(ran.count(), 0);
        schema.execute("{ value }").await;
        assert_eq!(ran.count(), 1);
        ran.0.store(0, Ordering::SeqCst);
    }
}

/// An error of a resolver that does not wait is at the field that failed.
#[tokio::test]
async fn a_plain_resolver_says_where_it_failed() {
    struct Query;

    #[Object]
    impl Query {
        fn inner(&self) -> Query {
            Query
        }

        fn fails(&self) -> Result<i32> {
            Err("no".into())
        }

        async fn fails_later(&self) -> Result<i32> {
            Err("no".into())
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for name in ["fails", "failsLater"] {
        let response = schema
            .execute(format!("{{ inner {{ here: {name} }} }}"))
            .await;
        assert_eq!(
            response.errors[0].path(),
            [
                PathSegment::Field("inner".to_owned()),
                PathSegment::Field("here".to_owned())
            ],
            "{name}"
        );
    }
}
