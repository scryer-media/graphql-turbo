// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The order in which the fields of a `serial` object run, and objects that are in a
//! response more than once. A field with a `batch` resolver beside the others changes
//! neither.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst},
};

use graphql_turbo::*;

#[derive(SimpleObject)]
#[graphql(serial, complex)]
struct Row {
    id: i32,
    /// Held by the object, but what it is changes.
    count: Count,
    #[graphql(skip)]
    x: Arc<AtomicI32>,
}

/// Reads the counter when it is written.
struct Count(Arc<AtomicI32>);

#[Scalar]
impl ScalarType for Count {
    fn parse(_: Value) -> InputValueResult<Self> {
        Ok(Self(Arc::default()))
    }

    fn to_value(&self) -> Value {
        self.0.load(SeqCst).into()
    }
}

impl Row {
    fn new(id: i32) -> Self {
        let x = Arc::new(AtomicI32::new(0));
        let count = Count(x.clone());
        Self { id, count, x }
    }
}

#[ComplexObject]
impl Row {
    async fn bump(&self) -> i32 {
        tokio::task::yield_now().await;
        self.x.fetch_add(1, SeqCst) + 1
    }

    async fn current(&self) -> i32 {
        self.x.load(SeqCst)
    }

    #[graphql(batch)]
    async fn label(rows: &[&Self], ctx: &Context<'_>) -> Vec<String> {
        ctx.data_unchecked::<Arc<AtomicUsize>>()
            .fetch_add(1, SeqCst);
        vec!["x".into(); rows.len()]
    }

    /// How far the counter of each is.
    #[graphql(batch)]
    async fn seen(rows: &[&Self]) -> Vec<i32> {
        rows.iter().map(|row| row.x.load(SeqCst)).collect()
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Shared {
    id: i32,
}

#[ComplexObject]
impl Shared {
    async fn path(&self, ctx: &Context<'_>) -> String {
        ctx.path_node.as_ref().unwrap().to_string()
    }

    /// The same without waiting.
    fn path_now(&self, ctx: &Context<'_>) -> String {
        ctx.path_node.as_ref().unwrap().to_string()
    }

    async fn broken(&self) -> Result<Option<i32>> {
        Err("broken".into())
    }

    #[graphql(batch)]
    async fn tag(rows: &[&Self], ctx: &Context<'_>) -> Vec<usize> {
        ctx.data_unchecked::<Arc<AtomicUsize>>()
            .fetch_add(rows.len(), SeqCst);
        vec![rows.len(); rows.len()]
    }

    /// One object for all of them.
    #[graphql(batch)]
    async fn next(rows: &[&Self]) -> Vec<Arc<Shared>> {
        let next = Arc::new(Shared { id: 2 });
        vec![next; rows.len()]
    }
}

struct Query(AtomicI32);

#[Object(serial)]
impl Query {
    async fn bump(&self) -> i32 {
        tokio::task::yield_now().await;
        self.0.fetch_add(1, SeqCst) + 1
    }

    async fn current(&self) -> i32 {
        self.0.load(SeqCst)
    }

    fn row(&self) -> Row {
        Row::new(1)
    }

    fn rows(&self) -> Vec<Row> {
        (1..=2).map(Row::new).collect()
    }

    fn shared(&self) -> Vec<Option<Arc<Shared>>> {
        let shared = Arc::new(Shared { id: 1 });
        vec![Some(shared.clone()), None, Some(shared)]
    }
}

async fn run(query: &str) -> (Response, usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query(AtomicI32::new(0)), EmptyMutation, EmptySubscription).unwrap();
    let request = Request::new(query).data(calls.clone());
    (schema.execute(request).await, calls.load(SeqCst))
}

#[tokio::test]
async fn the_fields_of_a_serial_object_run_in_order() {
    for (query, expected) in [
        ("{ bump current }", value!({ "bump": 1, "current": 1 })),
        ("{ current bump }", value!({ "current": 0, "bump": 1 })),
        (
            "{ row { bump current count } }",
            value!({ "row": { "bump": 1, "current": 1, "count": 1 } }),
        ),
        (
            "{ rows { bump current } }",
            value!({ "rows": [{ "bump": 1, "current": 1 }, { "bump": 1, "current": 1 }] }),
        ),
        (
            "{ rows { bump current label } }",
            value!({ "rows": [
                { "bump": 1, "current": 1, "label": "x" },
                { "bump": 1, "current": 1, "label": "x" },
            ] }),
        ),
        // Batch fields have their place in the order.
        (
            "{ rows { a: seen b: bump c: seen d: bump e: current label } }",
            value!({ "rows": [
                { "a": 0, "b": 1, "c": 1, "d": 2, "e": 2, "label": "x" },
                { "a": 0, "b": 1, "c": 1, "d": 2, "e": 2, "label": "x" },
            ] }),
        ),
        // So has what the object holds.
        (
            "{ rows { __typename a: count bump b: count label id } }",
            value!({ "rows": [
                { "__typename": "Row", "a": 0, "bump": 1, "b": 1, "label": "x", "id": 1 },
                { "__typename": "Row", "a": 0, "bump": 1, "b": 1, "label": "x", "id": 2 },
            ] }),
        ),
    ] {
        let (response, _) = run(query).await;
        assert!(response.is_ok(), "{query}: {response:?}");
        assert_eq!(response.data, expected, "{query}");
    }
}

/// They are still called once for all rows.
#[tokio::test]
async fn a_serial_object_keeps_its_batches() {
    let (response, calls) = run("{ rows { bump label } }").await;
    assert!(response.is_ok());
    assert_eq!(calls, 1);
}

#[tokio::test]
async fn a_shared_object_has_the_path_of_each_place() {
    for (query, expected) in [
        (
            "{ shared { path } }",
            value!({ "shared": [{ "path": "shared.0.path" }, null, { "path": "shared.2.path" }] }),
        ),
        (
            "{ shared { path pathNow tag id } }",
            value!({ "shared": [
                { "path": "shared.0.path", "pathNow": "shared.0.pathNow", "tag": 1, "id": 1 },
                null,
                { "path": "shared.2.path", "pathNow": "shared.2.pathNow", "tag": 1, "id": 1 },
            ] }),
        ),
        // One that a batch resolver returned for several.
        (
            "{ shared { next { path } } }",
            value!({ "shared": [
                { "next": { "path": "shared.0.next.path" } },
                null,
                { "next": { "path": "shared.2.next.path" } },
            ] }),
        ),
        (
            "{ shared { next { path tag } } }",
            value!({ "shared": [
                { "next": { "path": "shared.0.next.path", "tag": 1 } },
                null,
                { "next": { "path": "shared.2.next.path", "tag": 1 } },
            ] }),
        ),
    ] {
        let (response, calls) = run(query).await;
        assert!(response.is_ok(), "{query}: {response:?}");
        assert_eq!(response.data, expected, "{query}");
        assert!(calls <= 1, "{query}: the object is given once");
    }
}

#[tokio::test]
async fn an_error_in_a_shared_object_is_at_each_place() {
    let paths = |response: &Response| -> Vec<String> {
        let mut paths: Vec<_> = response
            .errors
            .iter()
            .map(|err| format!("{:?}", err.path()))
            .collect();
        paths.sort();
        paths
    };
    let (response, _) = run("{ shared { broken tag } }").await;
    assert_eq!(
        response.data,
        value!({ "shared": [{ "broken": null, "tag": 1 }, null, { "broken": null, "tag": 1 }] })
    );
    assert_eq!(
        paths(&response),
        [
            r#"[Field("shared"), Index(0), Field("broken")]"#,
            r#"[Field("shared"), Index(2), Field("broken")]"#,
        ]
    );
}
