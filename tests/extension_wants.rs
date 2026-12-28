// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
//! Which fields an extension is told of.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use futures_util::{FutureExt, Stream, StreamExt};
use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, FieldInfo, NextParseQuery,
        NextResolve, ResolveInfo,
    },
    parser::{self, types::ExecutableDocument},
    *,
};

type Told = Arc<Mutex<Vec<String>>>;

/// Writes down the fields it is asked about and those it is told of.
#[derive(Clone, Default)]
struct Notes {
    /// Whether it wants all fields, or those with a scalar, or only the others.
    all: bool,
    scalars: bool,
    disabled: Arc<AtomicBool>,
    asked: Told,
    told: Told,
    types: Told,
}

impl Notes {
    fn all() -> Self {
        Self {
            all: true,
            ..Self::default()
        }
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    fn told(&self) -> Vec<String> {
        std::mem::take(&mut self.told.lock().unwrap())
    }
}

impl ExtensionFactory for Notes {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }

    fn is_enabled(&self) -> bool {
        !self.disabled.load(Ordering::Relaxed)
    }
}

impl Extension for Notes {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        self.told.lock().unwrap().push(info.path_node.to_string());
        let types = format!("{} in {}", info.return_type, info.parent_type);
        self.types.lock().unwrap().push(types);
        Box::pin(next.run(ctx, info))
    }

    fn wants(&self, field: &FieldInfo<'_>) -> bool {
        let name = format!("{}.{}", field.parent_type, field.field.name());
        self.asked.lock().unwrap().push(name);
        self.all || field.is_leaf() == self.scalars
    }
}

struct Query;

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: i32,
    tags: Vec<String>,
}

#[ComplexObject]
impl Row {
    async fn name(&self) -> String {
        self.id.to_string()
    }

    #[graphql(batch)]
    async fn labels(rows: &[&Self]) -> Vec<Vec<String>> {
        rows.iter().map(|row| row.tags.clone()).collect()
    }

    #[graphql(guard = "Anyone")]
    async fn guarded(&self) -> i32 {
        4
    }

    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("no")))
    }

    async fn waits(&self) -> i32 {
        yields().await;
        self.id
    }

    async fn next(&self) -> Option<Row> {
        (self.id < 2).then(|| Row {
            id: self.id + 1,
            tags: Vec::new(),
        })
    }
}

/// Is there the second time it is asked.
async fn yields() {
    let mut first = true;
    std::future::poll_fn(|cx| {
        if std::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(())
    })
    .await
}

#[Object]
impl Query {
    async fn row(&self) -> Row {
        Row {
            id: 1,
            tags: vec!["a".into(), "b".into()],
        }
    }

    async fn rows(&self) -> Vec<Row> {
        vec![Row {
            id: 1,
            tags: vec!["a".into(), "b".into()],
        }]
    }

    async fn count(&self) -> i32 {
        3
    }
}

struct Anyone;

impl Guard for Anyone {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Ok(())
    }
}

struct Mutation;

#[Object]
impl Mutation {
    async fn set(&self, to: i32) -> i32 {
        yields().await;
        to
    }

    async fn fails(&self) -> Row {
        Row {
            id: 7,
            tags: Vec::new(),
        }
    }
}

fn schema(
    extensions: impl IntoIterator<Item = Notes>,
) -> Schema<Query, EmptyMutation, EmptySubscription> {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default());
    let schema = extensions
        .into_iter()
        .fold(schema, SchemaBuilder::extension);
    schema.finish().unwrap()
}

fn run(schema: &Schema<Query, EmptyMutation, EmptySubscription>, query: &str) -> String {
    let run = async { schema.execute(query).await };
    let response = futures_executor(run);
    assert!(response.is_ok(), "{:?}", response.errors);
    json::to_string(&response.data).unwrap()
}

fn futures_executor<T>(run: impl Future<Output = T>) -> T {
    futures_util::pin_mut!(run);
    loop {
        if let Some(done) = run.as_mut().now_or_never() {
            return done;
        }
    }
}

#[test]
fn an_extension_is_told_of_the_fields_it_wants() {
    let objects = Notes::default();
    let schema = schema([objects.clone()]);
    let data = run(&schema, "{ count row { id name waits next { id waits } } }");
    assert_eq!(
        data,
        r#"{"count":3,"row":{"id":1,"name":"1","waits":1,"next":{"id":2,"waits":2}}}"#
    );
    assert_eq!(objects.told(), ["row", "row.next"]);
    // It is asked once for each field of the query.
    let mut asked = objects.asked();
    asked.sort();
    let of_rows = [
        "Row.id",
        "Row.id",
        "Row.name",
        "Row.next",
        "Row.waits",
        "Row.waits",
    ];
    assert_eq!(asked[..2], ["Query.count", "Query.row"]);
    assert_eq!(asked[2..], of_rows);
}

/// The items of a list are told to those who are told of the list.
#[test]
fn items_are_as_their_list() {
    let (objects, all) = (Notes::default(), Notes::all());
    let schema = schema([objects.clone(), all.clone()]);
    let query = "{ rows { tags } }";
    for asked in [&["Query.rows", "Row.tags"][..], &[]] {
        assert_eq!(run(&schema, query), r#"{"rows":[{"tags":["a","b"]}]}"#);
        assert_eq!(objects.told(), ["rows", "rows.0"]);
        assert_eq!(
            all.told(),
            [
                "rows",
                "rows.0",
                "rows.0.tags",
                "rows.0.tags.0",
                "rows.0.tags.1"
            ]
        );
        assert_eq!(objects.asked(), asked);
    }
}

/// One that wants no field with objects is told of the scalars in them.
#[test]
fn a_field_that_nobody_wants_may_have_others_in_it() {
    let scalars = Notes {
        scalars: true,
        ..Notes::default()
    };
    let schema = schema([scalars.clone()]);
    let query = "{ count rows { id next { waits } } ...{ row { tags guarded } } }";
    let expected =
        r#"{"count":3,"rows":[{"id":1,"next":{"waits":2}}],"row":{"tags":["a","b"],"guarded":4}}"#;
    assert_eq!(run(&schema, query), expected);
    let mut told = scalars.told();
    told.sort();
    assert_eq!(
        told,
        [
            "count",
            "row.guarded",
            "row.tags",
            "row.tags.0",
            "row.tags.1",
            "rows.0.id",
            "rows.0.next.waits"
        ]
    );
}

/// A mutation runs its fields one after the other, and an error is where it was.
#[test]
fn errors_and_order_do_not_change() {
    let with = |extensions: Vec<Notes>| {
        let schema = Schema::build(Query, Mutation, EmptySubscription);
        let schema = extensions
            .into_iter()
            .fold(schema, SchemaBuilder::extension);
        let schema = schema.finish().unwrap();
        let query = "mutation { a: set(to: 1) b: fails { id fails } c: set(to: 2) }";
        json::to_string(&futures_executor(async { schema.execute(query).await })).unwrap()
    };
    let without = with(Vec::new());
    assert!(without.contains(r#""path":["b","fails"]"#), "{without}");
    assert_eq!(with(vec![Notes::default()]), without);
    assert_eq!(with(vec![Notes::all()]), without);
}

#[test]
fn each_extension_has_its_own_answer() {
    let (objects, all) = (Notes::default(), Notes::all());
    let schema = schema([objects.clone(), all.clone()]);
    let query = "{ count row { id next { name } } }";
    let expected = ["count", "row", "row.id", "row.next", "row.next.name"];
    for _ in 0..2 {
        run(&schema, query);
        assert_eq!(objects.told(), ["row", "row.next"]);
        assert_eq!(all.told(), expected);
    }

    // The answers stay with their extension when the one before it is not there.
    objects.disabled.store(true, Ordering::Relaxed);
    run(&schema, query);
    assert_eq!(objects.told(), [""; 0]);
    assert_eq!(all.told(), expected);
}

/// The answers of a request without the extension are not for those with it.
#[test]
fn an_extension_that_comes_later_is_asked_then() {
    let (objects, all) = (Notes::default(), Notes::all());
    objects.disabled.store(true, Ordering::Relaxed);
    let schema = schema([objects.clone(), all.clone()]);
    let query = "{ count row { id } }";
    run(&schema, query);
    assert_eq!(all.told(), ["count", "row", "row.id"]);
    objects.disabled.store(false, Ordering::Relaxed);
    run(&schema, query);
    assert_eq!(objects.told(), ["row"]);
    assert_eq!(all.told(), ["count", "row", "row.id"]);
}

/// A resolver for many objects gives each its list, with the type of the field.
#[test]
fn a_batch_has_the_types_of_the_field() {
    let all = Notes::all();
    let schema = schema([all.clone()]);
    run(&schema, "{ row { labels } }");
    assert_eq!(
        all.told(),
        ["row", "row.labels", "row.labels.0", "row.labels.1"]
    );
    assert_eq!(
        *all.types.lock().unwrap(),
        [
            "Row! in Query",
            "[String!]! in Row",
            "String! in [String!]",
            "String! in [String!]"
        ]
    );
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn numbers(&self) -> impl Stream<Item = Vec<i32>> {
        futures_util::stream::iter([vec![1], vec![2]])
    }

    async fn rows(&self) -> impl Stream<Item = Vec<Row>> {
        futures_util::stream::iter([vec![Row {
            id: 1,
            tags: Vec::new(),
        }]])
    }
}

#[test]
fn a_subscription_tells_of_its_events() {
    let (objects, all) = (Notes::default(), Notes::all());
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .extension(objects.clone())
        .extension(all.clone())
        .finish()
        .unwrap();
    let run = |query: &str| {
        let events = schema.execute_stream(query).collect::<Vec<_>>();
        assert!(futures_executor(events).iter().all(Response::is_ok));
    };
    run("subscription { numbers }");
    assert!(objects.told().is_empty());
    assert_eq!(all.told(), ["numbers", "numbers.0", "numbers", "numbers.0"]);
    run("subscription { rows { id } }");
    assert_eq!(objects.told(), ["rows", "rows.0"]);
    assert_eq!(all.told(), ["rows", "rows.0", "rows.0.id"]);
}

#[cfg(feature = "dynamic-schema")]
#[test]
fn a_dynamic_schema_does_the_same() {
    use graphql_turbo::dynamic::*;

    let list = |name: &str, ty: &str| {
        Field::new(name, TypeRef::named_nn_list_nn(ty), |_| {
            FieldFuture::new(async { Ok(Some(FieldValue::list([FieldValue::value(1)]))) })
        })
    };
    let objects = Notes::default();
    let schema = Schema::build("Query", None, None)
        .register(Object::new("Row").field(list("numbers", TypeRef::INT)))
        .register(
            Object::new("Query")
                .field(list("rows", "Row"))
                .field(list("numbers", TypeRef::INT)),
        )
        .extension(objects.clone())
        .finish()
        .unwrap();
    let response = futures_executor(schema.execute("{ numbers rows { numbers } }"));
    let data = json::to_string(&response).unwrap();
    assert_eq!(data, r#"{"data":{"numbers":[1],"rows":[{"numbers":[1]}]}}"#);
    assert_eq!(objects.told(), ["rows", "rows.0"]);
}

/// Gives every schema that has it the same document, as a cache of them does.
#[derive(Clone)]
struct OneDocument(Arc<ExecutableDocument>);

impl ExtensionFactory for OneDocument {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

impl Extension for OneDocument {
    fn parse_query<'a>(
        &'a self,
        _ctx: &'a ExtensionContext<'_>,
        _query: &'a str,
        _variables: &'a Variables,
        _next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(std::future::ready(Ok(self.0.clone())))
    }
}

/// An answer is for the extensions of one schema, and not for others with the document.
#[test]
fn two_schemas_with_one_document() {
    let query = "{ count row { id } }";
    let document = OneDocument(Arc::new(parser::parse_query(query).unwrap()));
    let told = [true, false].map(|scalars| {
        let notes = Notes {
            scalars,
            ..Notes::default()
        };
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(notes.clone())
            .extension(document.clone())
            .finish()
            .unwrap();
        run(&schema, query);
        notes.told()
    });
    assert_eq!(told[0], ["count", "row.id"]);
    assert_eq!(told[1], ["row"]);
}

/// The name of a type is no field of it, so nobody is asked about it or told of it.
#[test]
fn nobody_is_told_of_type_names() {
    for notes in [Notes::default(), Notes::all()] {
        let schema = schema([notes.clone()]);
        let query = "{ __typename @include(if: true) row { __typename labels ...R } __schema { __typename } }
            fragment R on Row { name again: __typename next { __typename waits } }";
        let data = run(&schema, query);
        assert!(
            data.starts_with(r#"{"__typename":"Query","row":{"__typename":"Row""#),
            "{data}"
        );
        let told = notes.told();
        assert!(
            !told
                .iter()
                .any(|path| path.ends_with("__typename") || path.ends_with("again")),
            "{told:?}"
        );
        assert!(told.contains(&"row.next".to_owned()), "{told:?}");
        assert!(
            !notes
                .asked()
                .iter()
                .any(|field| field.ends_with("__typename"))
        );
    }
}
