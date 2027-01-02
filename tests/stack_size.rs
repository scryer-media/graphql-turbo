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

use futures_util::future::{BoxFuture, FutureExt, poll_fn};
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

/// With fields that are resolved for many of these at once.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Many {
    one: i32,
}

#[ComplexObject]
impl Many {
    async fn now(&self) -> i32 {
        1
    }

    async fn later(&self) -> i32 {
        Query::later_too().await
    }

    async fn levels(&self, nest: Nest) -> usize {
        nest.levels()
    }

    #[graphql(batch)]
    async fn batched(all: &[&Self]) -> Vec<i32> {
        all.iter().map(|one| one.one).collect()
    }

    #[graphql(batch)]
    async fn many(all: &[&Self]) -> Vec<Vec<Many>> {
        all.iter().map(|one| vec![Many { one: one.one }]).collect()
    }
}

struct Query;

impl Query {
    /// Is there when it is asked for the second time.
    async fn later_too() -> i32 {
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
}

#[Object]
impl Query {
    async fn levels(&self, nest: Nest) -> usize {
        nest.levels()
    }

    async fn now(&self) -> i32 {
        1
    }

    async fn later(&self) -> i32 {
        Query::later_too().await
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

    async fn many(&self) -> Vec<Many> {
        vec![Many { one: 1 }]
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
    let variables: Variables = serde_json::from_str(&json).unwrap();
    let request = Request::new(format!("query($nest: Nest!) {query}")).variables(variables);
    let response = execute(2048, &schema(true), request);
    assert_eq!(response.errors, []);
    let text = serde_json::to_string(&response.data).unwrap();
    assert!(
        text.contains(&format!(r#"{{"levels":{levels}}}"#)),
        "{text}"
    );
}

/// Variables that come as JSON stay as they were read, however deep they are. They are read on
/// a stack that is small for that.
#[test]
fn deep_variables_of_a_body() {
    // For some levels, and for all that there can be.
    let (small, large) = if cfg!(unoptimized) {
        (256, 512)
    } else {
        (64, 256)
    };
    for (depth, kib) in [(7, small), (48, large), (JSON_DEPTH, large)] {
        // The request and the variables are two of them.
        let levels = depth - 2;
        let body = format!(
            r#"{{"query":"query($nest: Nest!) {{ levels(nest: $nest) }}","variables":{{"nest":{}{{}}{}}}}}"#,
            r#"{"list":"#.repeat(levels - 1),
            "}".repeat(levels - 1)
        );
        let read = move || {
            let body = body.as_bytes();
            let options = http::RequestOptions::default();
            let batch = http::receive_batch_body(Some("application/json"), body, options);
            let batch = batch.now_or_never().expect("all of it is there");
            batch.unwrap().into_single().unwrap()
        };
        let thread = thread::Builder::new().stack_size(kib << 10);
        let request = thread.spawn(read).unwrap().join().unwrap();
        let is_kept = request.variables.lent("nest").unwrap().as_value().is_none();
        assert!(is_kept, "{depth}");
        let response = execute(2048, &schema(false), request);
        assert_eq!(response.errors, [], "{depth}");
        assert_eq!(response.data, value!({ "levels": levels }), "{depth}");
    }
}

/// What comes later, with fragments and lists in each other.
#[cfg(feature = "incremental-delivery")]
mod in_parts {
    use futures_util::StreamExt;

    use super::*;

    /// How deep fields and selection sets may be in each other.
    const MOST: (usize, usize) = if cfg!(feature = "grow-stack") {
        (256, 512)
    } else {
        (DEPTH, 128)
    };

    /// How many parts are in each other at most. More are not left for later.
    const PARTS: usize = 16;

    /// Three quarters of what a thread of a server has.
    const KIB: usize = 1536;

    /// `outer` with all of it again in its place for that, so often. The selection sets of the
    /// last one are as deep as they can be.
    fn nested(outer: &str, times: usize, last: &str) -> String {
        let (begin, end) = outer.split_once("INNER").unwrap();
        format!(
            "{{ {}end: {last}{} }}",
            begin.repeat(times),
            end.repeat(times)
        )
    }

    /// Sends all of it, and gives how many payloads there were and how many parts.
    fn send(kib: usize, request: impl Into<Request>, directives: bool) -> (usize, usize) {
        let request = request.into().accept_parts();
        let (fields, sets) = MOST;
        let mut schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        if directives {
            schema = schema.extension(Watch).directive(around);
        }
        let schema = schema
            .limit_recursive_depth(fields)
            .limit_nested_selections(sets)
            .limit_nested_directives(DIRECTIVES.max(fields))
            .finish()
            .unwrap();
        let run = move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.unwrap().block_on(async {
                let all: Vec<_> = schema.execute_stream(request).collect().await;
                let mut parts = 0;
                for response in &all {
                    assert_eq!(response.errors, []);
                    let ended = response.delivery().map_or(&[][..], |it| &it.completed);
                    assert!(ended.iter().all(|part| part.errors.is_empty()));
                    parts += ended.len();
                }
                (all.len(), parts)
            })
        };
        let thread = thread::Builder::new().stack_size(kib << 10);
        thread.spawn(run).unwrap().join().unwrap()
    }

    /// Each with a field of its own, so that it is a part of the one around it.
    #[test]
    fn fragments_in_each_other() {
        for times in [PARTS, PARTS + 1, MOST.1 - 1] {
            for last in ["now", "later"] {
                let mut query = format!("a{times}: {last}");
                for at in (0..times).rev() {
                    query = format!("a{at}: {last} ... @defer {{ {query} }}");
                }
                let sent = send(KIB, format!("{{ {query} }}"), false);
                assert_eq!(sent, (PARTS + 1, PARTS), "{times}");
            }
        }
    }

    /// Runs a shape as deep as it can be, also with directives around each field and an
    /// argument that is as deep as JSON can be. `each` is how many parts there are in it.
    fn run(outer: &str, each: usize) {
        let sets = outer.matches('{').count();
        let times = MOST.0.min((MOST.1 - 1) / sets);
        for (directives, last) in [
            (false, "now"),
            (false, "later"),
            (true, "later"),
            (false, "levels(nest: $nest)"),
            (true, "levels(nest: $nest)"),
        ] {
            // A field has two directives at most, and there may be this many.
            let times = if directives {
                times.min(DIRECTIVES.max(MOST.0) / 2)
            } else {
                times
            };
            let expected = (times * each).min(PARTS);
            let mut outer = outer.replace("AROUND", if directives { "@around" } else { "" });
            if each == 1 && directives && !outer.contains("@stream") {
                outer = outer.replace("@around", "@around @around");
            }
            let mut query = nested(&outer, times, last);
            let mut variables = Variables::default();
            if last.contains("$nest") {
                query = format!("query($nest: Nest!) {query}");
                let levels = JSON_DEPTH - 2;
                let json = format!(
                    r#"{{"nest":{}{{}}{}}}"#,
                    r#"{"list":"#.repeat(levels),
                    "}".repeat(levels)
                );
                variables = serde_json::from_str(&json).unwrap();
            }
            let request = Request::new(query).variables(variables);
            // The argument takes more than all else, see `deep_arguments_of_deep_queries`.
            let kib = if last.contains("$nest") { 2048 } else { KIB };
            let (_, sent) = send(kib, request, directives);
            assert_eq!(sent, expected, "{outer} {last}");
        }
    }

    /// Objects in the parts of each other.
    #[test]
    fn fragments_in_nested_objects() {
        for field in ["plain", "list", "lists", "result", "many"] {
            for (outer, parts) in [
                ("now ... @defer { FIELD AROUND { INNER } }", 1),
                ("now FIELD AROUND { now ... @defer { INNER } }", 1),
                // None of these selection sets is one too many.
                (
                    "now ... @defer { a: now ... @defer { b: now ... @defer { FIELD AROUND { INNER } } } }",
                    3,
                ),
            ] {
                run(&outer.replace("FIELD", field), parts);
            }
        }
    }

    /// Lists in the items of each other.
    #[test]
    fn streams_in_each_other() {
        for field in ["list", "lists", "many"] {
            for (outer, parts) in [
                ("now FIELD AROUND @stream { INNER }", 1),
                ("now ... @defer { FIELD AROUND @stream { INNER } }", 2),
                ("now FIELD AROUND @stream { now ... @defer { INNER } }", 2),
            ] {
                run(&outer.replace("FIELD", field), parts);
            }
        }
    }
}
