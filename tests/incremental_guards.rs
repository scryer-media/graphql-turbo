// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A field that `@defer` or `@stream` leaves for later has the same guards as any other: that
//! of the object, that of the impl and its own are asked in this order, the first that refuses
//! is the only error, and then the resolver does not run.
#![cfg(feature = "incremental-delivery")]

use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use graphql_turbo::*;

/// The guards that were asked and the resolvers that ran, in this order.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<&'static str>>>);

/// The guard that refuses.
struct Refuses(&'static str);

fn ran(ctx: &Context<'_>) {
    ctx.data_unchecked::<Log>().0.lock().unwrap().push("ran");
}

fn ask(ctx: &Context<'_>, name: &'static str) -> Result<()> {
    ctx.data_unchecked::<Log>().0.lock().unwrap().push(name);
    match ctx.data_unchecked::<Refuses>().0 == name {
        true => Err(name.into()),
        false => Ok(()),
    }
}

struct Now(&'static str);

impl Guard for Now {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        ask(ctx, self.0)
    }
}

/// Has to wait first.
struct Later(&'static str);

impl Guard for Later {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        tokio::task::yield_now().await;
        ask(ctx, self.0)
    }
}

struct Doc;

#[Object(guard = "Now(\"object\")")]
impl Doc {
    #[graphql(skip_object_guard)]
    async fn id(&self) -> i32 {
        1
    }

    #[graphql(guard = "Now(\"own\")")]
    async fn own(&self, ctx: &Context<'_>) -> Option<i32> {
        ran(ctx);
        Some(1)
    }

    #[graphql(guard = "Now(\"own\")")]
    async fn sure(&self, ctx: &Context<'_>) -> i32 {
        ran(ctx);
        1
    }

    #[graphql(guard = "Now(\"own\")")]
    async fn list(&self, ctx: &Context<'_>) -> Option<Vec<i32>> {
        ran(ctx);
        Some(vec![1, 2])
    }
}

/// The same with the guard of an impl between the two, and with guards that wait.
#[derive(SimpleObject, Clone)]
#[graphql(complex, guard = "Later(\"object\")")]
struct Row {
    #[graphql(skip_object_guard)]
    id: i32,
    #[graphql(guard = "Now(\"own\")")]
    held: Option<Vec<i32>>,
}

#[ComplexObject(guard = "Now(\"impl\")")]
impl Row {
    #[graphql(guard = "Later(\"own\")")]
    async fn own(&self, ctx: &Context<'_>) -> Option<i32> {
        ran(ctx);
        Some(1)
    }

    #[graphql(guard = "Later(\"own\")")]
    async fn list(&self, ctx: &Context<'_>) -> Option<Vec<i32>> {
        ran(ctx);
        Some(vec![1, 2])
    }

    #[graphql(batch, guard = "Now(\"own\")")]
    async fn batch(rows: &[&Self], ctx: &Context<'_>) -> Vec<Option<i32>> {
        ran(ctx);
        vec![Some(1); rows.len()]
    }
}

struct Query;

#[Object]
impl Query {
    async fn doc(&self) -> Doc {
        Doc
    }

    async fn row(&self) -> Row {
        Row {
            id: 1,
            held: Some(vec![1, 2]),
        }
    }
}

fn of_types() -> AnyExecutor {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    schema.unwrap().into_any()
}

#[cfg(feature = "dynamic-schema")]
fn of_names() -> AnyExecutor {
    use dynamic::{Field, FieldFuture, FieldValue, Object, TypeRef};

    let field = |name: &str, ty: TypeRef, value: Value| {
        Field::new(name, ty, move |ctx| {
            ran(&ctx);
            FieldFuture::from_value(Some(value.clone()))
        })
        .guard(|ctx: &Context<'_>| ask(ctx, "own"))
    };
    let int = || TypeRef::named_nn(TypeRef::INT);
    let doc = Object::new("Doc")
        .guard(|ctx: &Context<'_>| ask(ctx, "object"))
        .field(
            Field::new("id", int(), |_| {
                FieldFuture::from_value(Some(Value::from(1)))
            })
            .skip_object_guard(),
        )
        .field(field("own", TypeRef::named(TypeRef::INT), 1.into()))
        .field(field("sure", int(), 1.into()))
        .field(field(
            "list",
            TypeRef::named_nn_list(TypeRef::INT),
            Value::List(vec![1.into(), 2.into()]),
        ));
    let query = Object::new("Query").field(Field::new("doc", TypeRef::named_nn("Doc"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    }));
    let schema = dynamic::Schema::build("Query", None, None);
    let schema = schema.register(doc).register(query).finish();
    schema.unwrap().into_any()
}

/// All responses to the query, and what happened for it.
async fn run(
    schema: &AnyExecutor,
    query: &str,
    refuses: &'static str,
) -> (Vec<String>, Vec<&'static str>) {
    let log = Log::default();
    let request = Request::new(query).data(log.clone()).data(Refuses(refuses));
    let responses = schema.execute_stream(request.accept_parts(), None);
    let json = responses.map(|response| serde_json::to_string(&response).unwrap());
    let json = json.collect().await;
    let log = std::mem::take(&mut *log.0.lock().unwrap());
    (json, log)
}

const TOLD: &str =
    r#"{"data":{"doc":{"id":1}},"pending":[{"id":"0","path":["doc"]}],"hasNext":true}"#;

fn error(name: &str, column: usize, field: &str) -> String {
    format!(
        r#"{{"message":"{name}","locations":[{{"line":1,"column":{column}}}],"path":["doc","{field}"]}}"#
    )
}

/// What a deferred part has, and what ends it.
fn part(rest: &str) -> String {
    format!(r#"{{"incremental":[{{"id":"0",{rest}}}],"completed":[{{"id":"0"}}],"hasNext":false}}"#)
}

#[tokio::test]
async fn a_field_that_is_left_for_later_has_all_guards() {
    let own = "{ doc { id ... @defer { own } } }";
    let sure = "{ doc { id ... @defer { sure } } }";
    let list = "{ doc { id list @stream(initialCount: 1) } }";
    let refused = |name| {
        let error = error(name, 25, "own");
        part(&format!(r#""data":{{"own":null}},"errors":[{error}]"#))
    };
    let failed = |name| {
        let error = error(name, 25, "sure");
        format!(r#"{{"completed":[{{"id":"0","errors":[{error}]}}],"hasNext":false}}"#)
    };
    // The guards are asked before it is known that there is a list to stream.
    let no_list = |name| {
        let error = error(name, 12, "list");
        format!(r#"{{"errors":[{error}],"data":{{"doc":{{"id":1,"list":null}}}}}}"#)
    };
    let told = || TOLD.to_owned();
    let all: [(&str, &'static str, Vec<String>, &[&str]); 9] = [
        (own, "", vec![told(), part(r#""data":{"own":1}"#)], &["object", "own", "ran"]),
        (own, "object", vec![told(), refused("object")], &["object"]),
        (own, "own", vec![told(), refused("own")], &["object", "own"]),
        (sure, "", vec![told(), part(r#""data":{"sure":1}"#)], &["object", "own", "ran"]),
        (sure, "object", vec![told(), failed("object")], &["object"]),
        (sure, "own", vec![told(), failed("own")], &["object", "own"]),
        (
            list,
            "",
            vec![
                r#"{"data":{"doc":{"id":1,"list":[1]}},"pending":[{"id":"0","path":["doc","list"]}],"hasNext":true}"#.to_owned(),
                part(r#""items":[2]"#),
            ],
            &["object", "own", "ran"],
        ),
        (list, "object", vec![no_list("object")], &["object"]),
        (list, "own", vec![no_list("own")], &["object", "own"]),
    ];
    let schemas = [
        ("types", of_types()),
        #[cfg(feature = "dynamic-schema")]
        ("names", of_names()),
    ];
    for (kind, schema) in &schemas {
        for (query, refuses, responses, log) in &all {
            let (json, asked) = run(schema, query, refuses).await;
            assert_eq!(&json, responses, "{kind}: {query} without {refuses}");
            assert_eq!(&asked, log, "{kind}: {query} without {refuses}");
        }
    }
}

/// Only a schema of types has an impl with a guard, fields that are held and resolvers that
/// take many objects.
#[tokio::test]
async fn the_guard_of_an_impl_is_asked_for_a_field_that_is_left_for_later() {
    let schema = of_types();
    for (field, all) in [
        ("... @defer { own }", &["object", "impl", "own", "ran"][..]),
        ("... @defer { batch }", &["object", "impl", "own", "ran"]),
        ("... @defer { held }", &["object", "own"]),
        ("list @stream", &["object", "impl", "own", "ran"]),
        ("held @stream", &["object", "own"]),
        (
            "... @defer { list @stream }",
            &["object", "impl", "own", "ran"],
        ),
        ("... @defer { held @stream }", &["object", "own"]),
    ] {
        let query = format!("{{ row {{ id {field} }} }}");
        for refuses in ["object", "impl", "own", ""] {
            let (json, asked) = run(&schema, &query, refuses).await;
            let json = json.concat();
            let errors = json.matches(r#""message""#).count();
            match all.iter().position(|name| *name == refuses) {
                Some(at) => {
                    assert_eq!(asked, all[..=at], "{query} without {refuses}");
                    let message = format!(r#""message":"{refuses}""#);
                    assert_eq!((errors, json.contains(&message)), (1, true), "{json}");
                }
                None => {
                    assert_eq!((&asked[..], errors), (all, 0), "{query}: {json}");
                }
            }
        }
    }
}
