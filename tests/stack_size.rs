// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much stack a query as deep as the default limit takes. A thread of a server has
//! 2 MiB most often, and a build without optimizations takes several times what one with
//! them does. A test in here that takes more than its thread has ends the process.

#![cfg(feature = "resolvers")]

use std::{
    sync::Arc,
    task::{Context as TaskContext, Poll},
    thread,
};

use futures_util::future::{BoxFuture, poll_fn};
use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    *,
};

/// How many fields are in one another besides the last one: the most that a schema
/// allows by default.
const DEPTH: usize = 32;

struct Around;

impl CustomDirective for Around {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { resolve.await })
    }
}

#[Directive(location = "Field", repeatable)]
fn around() -> impl CustomDirective {
    Around
}

struct Watch;

impl ExtensionFactory for Watch {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Watch)
    }
}

impl Extension for Watch {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { next.run(ctx, info).await })
    }
}

struct Query;

#[Object]
impl Query {
    async fn now(&self) -> i32 {
        1
    }

    /// Is there when it is asked for the second time.
    async fn later(&self) -> i32 {
        let mut waited = false;
        poll_fn(|cx: &mut TaskContext<'_>| {
            if waited {
                return Poll::Ready(1);
            }
            waited = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await
    }

    async fn plain(&self) -> Query {
        Query
    }

    async fn list(&self) -> Vec<Query> {
        vec![Query]
    }

    async fn lists(&self) -> Option<Vec<Option<Vec<Query>>>> {
        Some(vec![Some(vec![Query])])
    }

    async fn result(&self) -> Result<Option<Query>> {
        Ok(Some(Query))
    }
}

/// `field` in itself, with so many directives at each depth.
fn deep(field: &str, last: &str, directives: impl Fn(usize) -> usize) -> String {
    let many = |depth| "@around ".repeat(directives(depth));
    let mut query = format!("{{ {last} {}}}", many(DEPTH));
    for depth in (0..DEPTH).rev() {
        query = format!("{{ {field} {}{query} }}", many(depth));
    }
    query
}

/// Runs every shape of query on a thread with so much stack.
fn run(kib: usize, extension: bool, directives: fn(usize) -> usize) {
    let mut schema = Schema::build(Query, EmptyMutation, EmptySubscription).directive(around);
    if extension {
        schema = schema.extension(Watch);
    }
    let schema = schema.finish().unwrap();
    for field in ["plain", "list", "lists", "result"] {
        for last in ["now", "later"] {
            let query = deep(field, last, directives);
            let schema = schema.clone();
            let run = move || {
                let runtime = tokio::runtime::Builder::new_current_thread().build();
                runtime.unwrap().block_on(schema.execute(query))
            };
            let thread = thread::Builder::new().stack_size(kib << 10);
            let response = thread.spawn(run).unwrap().join().unwrap();
            assert_eq!(response.errors, [], "{field} {last}");
            let text = serde_json::to_string(&response.data).unwrap();
            assert_eq!(text.matches(field).count(), DEPTH);
            assert!(text.contains(&format!(r#"{{"{last}":1}}"#)), "{text}");
        }
    }
}

#[test]
fn deep_queries() {
    run(768, false, |_| 0);
}

#[test]
fn deep_queries_with_an_extension() {
    run(1024, true, |_| 0);
}

#[test]
fn deep_queries_with_directives() {
    run(1024, false, |depth| if depth == 0 { 0 } else { 2 });
    run(1024, false, |depth| if depth < 2 { 32 } else { 0 });
    run(1024, false, |depth| if depth < DEPTH - 1 { 0 } else { 32 });
}

#[test]
fn deep_queries_with_an_extension_and_directives() {
    run(1024, true, |depth| if depth == 0 { 0 } else { 2 });
    run(1024, true, |depth| if depth < 2 { 32 } else { 0 });
    run(1024, true, |depth| if depth < DEPTH - 1 { 0 } else { 32 });
}
