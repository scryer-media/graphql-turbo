// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One error for a place in the response: a resolver of a dynamic schema that reports an error
//! and returns `null` where none may be has only its own.
//!
//! The case is that of upstream pull request 1854, by its author. The tests are written here.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    PathSegment, Pos, Response, ServerError,
    dynamic::{
        Field, FieldFuture, FieldValue, Object, ResolverContext, Schema, Subscription,
        SubscriptionField, SubscriptionFieldFuture, TypeRef,
    },
};

const UNWANTED: &str = "internal: non-null types require a return value";

fn field(name: &str) -> PathSegment {
    PathSegment::Field(name.into())
}

/// Reports an error with that path.
fn report(ctx: &ResolverContext<'_>, message: &str, path: Vec<PathSegment>) {
    let pos = Pos { line: 7, column: 9 };
    ctx.add_error(ServerError::new(message, Some(pos)).with_path(path));
}

/// The messages of the errors with their paths, and the data.
fn told(response: &Response) -> (Vec<(String, String)>, String) {
    let errors = response.errors.iter();
    let errors = errors.map(|error| (error.message.clone(), error.path_text().unwrap_or_default()));
    (errors.collect(), response.data.to_string())
}

fn expected(errors: &[(&str, &str)], data: &str) -> (Vec<(String, String)>, String) {
    let errors = errors.iter();
    let errors = errors.map(|(message, path)| (message.to_string(), path.to_string()));
    (errors.collect(), data.to_string())
}

fn int() -> TypeRef {
    TypeRef::named_nn(TypeRef::INT)
}

fn item_of(_: ResolverContext<'_>) -> FieldFuture<'_> {
    FieldFuture::Value(Some(FieldValue::owned_any(())))
}

fn schema() -> Schema {
    let item = Object::new("Item")
        .field(Field::new("now", int(), |ctx| {
            report(&ctx, "why", vec![field("item"), field("now")]);
            FieldFuture::Value(None)
        }))
        .field(Field::new("silent", int(), |_| FieldFuture::Value(None)));
    let query = Object::new("Query")
        .field(Field::new("now", int(), |ctx| {
            report(&ctx, "why", vec![field("now")]);
            FieldFuture::Value(Some(FieldValue::NULL))
        }))
        .field(Field::new("later", int(), |ctx| {
            FieldFuture::new(async move {
                report(&ctx, "why", vec![field("other")]);
                Ok(FieldValue::none())
            })
        }))
        .field(Field::new("twice", int(), |ctx| {
            report(&ctx, "one", vec![field("twice")]);
            report(&ctx, "two", vec![field("twice")]);
            FieldFuture::Value(None)
        }))
        .field(Field::new("elsewhere", int(), |ctx| {
            report(&ctx, "note", vec![field("now")]);
            FieldFuture::Value(None)
        }))
        .field(Field::new("nowhere", int(), |ctx| {
            report(&ctx, "note", vec![]);
            FieldFuture::Value(None)
        }))
        .field(Field::new("fine", int(), |ctx| {
            report(&ctx, "note", vec![field("fine")]);
            FieldFuture::Value(Some(FieldValue::value(1)))
        }))
        .field(Field::new(
            "list",
            TypeRef::named_nn_list(TypeRef::INT),
            |ctx| {
                report(&ctx, "why", vec![field("list"), PathSegment::Index(1)]);
                let items = [FieldValue::value(1), FieldValue::NULL];
                FieldFuture::Value(Some(FieldValue::list(items)))
            },
        ))
        .field(Field::new("item", TypeRef::named("Item"), item_of))
        .field(Field::new("sure", TypeRef::named_nn("Item"), item_of));
    Schema::build("Query", None, None)
        .register(item)
        .register(query)
        .finish()
        .unwrap()
}

#[tokio::test]
async fn the_error_of_the_resolver_is_the_only_one() {
    let schema = schema();
    for (query, errors, data) in [
        ("{ now }", &[("why", "now")][..], "null"),
        (
            "{ fine other: later }",
            &[("note", "fine"), ("why", "other")],
            "null",
        ),
        // Those that the resolver reported are all kept.
        ("{ twice }", &[("one", "twice"), ("two", "twice")], "null"),
        ("{ list }", &[("why", "list.1")], "{list: null}"),
        // The parent is `null` because of it.
        ("{ item { now } }", &[("why", "item.now")], "{item: null}"),
        ("{ item: sure { now } }", &[("why", "item.now")], "null"),
    ] {
        let response = schema.execute(query).await;
        assert_eq!(told(&response), expected(errors, data), "{query}");
    }

    let response = schema.execute("{ now }").await;
    assert_eq!(response.errors[0].locations(), [Pos { line: 7, column: 9 }]);
    assert_eq!(response.errors[0].code, None);
}

#[tokio::test]
async fn a_null_that_nobody_told_of_is_an_error() {
    let schema = schema();
    for (query, errors, data) in [
        (
            "{ item { silent } }",
            &[(UNWANTED, "item.silent")][..],
            "{item: null}",
        ),
        (
            "{ item: sure { silent } }",
            &[(UNWANTED, "item.silent")],
            "null",
        ),
        // The error is about another field, or about none.
        (
            "{ elsewhere }",
            &[("note", "now"), (UNWANTED, "elsewhere")],
            "null",
        ),
        (
            "{ nowhere }",
            &[("note", ""), (UNWANTED, "nowhere")],
            "null",
        ),
        ("{ fine }", &[("note", "fine")], "{fine: 1}"),
    ] {
        let response = schema.execute(query).await;
        let (mut got, got_data) = told(&response);
        let (mut want, want_data) = expected(errors, data);
        got.sort();
        want.sort();
        assert_eq!((got, got_data), (want, want_data), "{query}");
    }
}

#[tokio::test]
async fn each_event_has_its_own_error() {
    let entry = Object::new("Entry").field(Field::new("value", int(), |ctx| {
        FieldFuture::new(async move {
            let given = *ctx.parent_value.try_downcast_ref::<Option<i32>>()?;
            if given == Some(0) {
                report(&ctx, "why", vec![field("changed"), field("value")]);
                return Ok(None);
            }
            Ok(given.map(FieldValue::value))
        })
    }));
    let query = Object::new("Query").field(Field::new("ready", int(), |_| {
        FieldFuture::Value(Some(FieldValue::value(1)))
    }));
    let changed = SubscriptionField::new("changed", TypeRef::named_nn("Entry"), |_| {
        SubscriptionFieldFuture::new(async {
            let events = [Some(0), None, Some(3)];
            Ok(stream::iter(
                events.map(|event| Ok(FieldValue::owned_any(event))),
            ))
        })
    });
    let schema = Schema::build("Query", None, Some("Subscription"))
        .register(entry)
        .register(query)
        .register(Subscription::new("Subscription").field(changed))
        .finish()
        .unwrap();
    let responses = schema
        .execute_stream("subscription { changed { value } }")
        .collect::<Vec<_>>()
        .await;
    let responses: Vec<_> = responses.iter().map(told).collect();
    assert_eq!(
        responses,
        [
            expected(&[("why", "changed.value")], "null"),
            expected(&[(UNWANTED, "changed.value")], "null"),
            expected(&[], "{changed: {value: 3}}"),
        ]
    );
}
