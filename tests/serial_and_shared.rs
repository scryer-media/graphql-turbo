// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Objects that are in a response more than once. A field with a `batch` resolver beside
//! the others does not change what they give.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

use graphql_turbo::*;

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

struct Query;

#[Object]
impl Query {
    fn shared(&self) -> Vec<Option<Arc<Shared>>> {
        let shared = Arc::new(Shared { id: 1 });
        vec![Some(shared.clone()), None, Some(shared)]
    }
}

async fn run(query: &str) -> (Response, usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let request = Request::new(query).data(calls.clone());
    (schema.execute(request).await, calls.load(SeqCst))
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
