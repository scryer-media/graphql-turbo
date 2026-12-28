// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much stack a query takes that is as deep as is safe, which is the default limit.
//! A thread of a server has 2 MiB most often, and a build without optimizations takes
//! several times what one with them does. A test in here that takes more than its thread
//! has ends the process.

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

/// How many fields are in one another besides the last one: the most that is safe,
/// which a schema allows by default.
const DEPTH: usize = 32;

/// The same for custom directives that run inside of each other.
const DIRECTIVES: usize = 64;

/// How many lists and objects JSON can have inside each other.
const JSON_DEPTH: usize = 127;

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

/// One that is not in a list is read as a list of one.
#[derive(InputObject)]
struct Nest {
    list: Option<Vec<Nest>>,
}

impl Nest {
    fn levels(&self) -> usize {
        let inner = self.list.iter().flatten().map(Self::levels).max();
        1 + inner.unwrap_or_default()
    }
}

struct Query;

#[Object]
impl Query {
    async fn levels(&self, nest: Nest) -> usize {
        nest.levels()
    }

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

fn schema(extension: bool) -> Schema<Query, EmptyMutation, EmptySubscription> {
    let mut schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .directive(around)
        .limit_recursive_depth(DEPTH)
        .limit_nested_directives(DIRECTIVES);
    if extension {
        schema = schema.extension(Watch);
    }
    schema.finish().unwrap()
}

/// Executes a request on a thread with so much stack.
fn execute(
    kib: usize,
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    request: impl Into<Request>,
) -> Response {
    let (schema, request) = (schema.clone(), request.into());
    let run = move || {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        runtime.unwrap().block_on(schema.execute(request))
    };
    let thread = thread::Builder::new().stack_size(kib << 10);
    thread.spawn(run).unwrap().join().unwrap()
}

/// Runs every shape of query on a thread with so much stack.
fn run(kib: usize, extension: bool, directives: fn(usize) -> usize) {
    let schema = schema(extension);
    for field in ["plain", "list", "lists", "result"] {
        for last in ["now", "later"] {
            let query = deep(field, last, directives);
            let response = execute(kib, &schema, query);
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

/// An argument that is as deep as JSON can be, for the deepest field. This takes more than
/// all else, and no limit of a schema makes it less.
#[test]
fn deep_arguments_of_deep_queries() {
    let query = deep("lists", "levels(nest: $nest)", |depth| {
        if depth == 0 { 0 } else { 2 }
    });
    // The variables are an object too.
    let levels = JSON_DEPTH - 1;
    let json = format!(
        r#"{{"nest":{}{{}}{}}}"#,
        r#"{"list":"#.repeat(levels - 1),
        "}".repeat(levels - 1)
    );
    let variables = Variables::from_json(serde_json::from_str(&json).unwrap());
    let request = Request::new(format!("query($nest: Nest!) {query}")).variables(variables);
    let response = execute(2048, &schema(true), request);
    assert_eq!(response.errors, []);
    let text = serde_json::to_string(&response.data).unwrap();
    assert!(
        text.contains(&format!(r#"{{"levels":{levels}}}"#)),
        "{text}"
    );
}
