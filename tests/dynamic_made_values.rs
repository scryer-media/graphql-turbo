// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The same as `made_values`, for a dynamic schema.

#![cfg(feature = "dynamic-schema")]

use futures_util::StreamExt;
use graphql_turbo::{
    ErrorCode, Request, Response, Value, Variables,
    dynamic::{
        Field, FieldFuture, FieldValue, InputObject, InputValue, Object, ResolverContext, Schema,
        Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef,
    },
    value,
};

/// How long the first argument is, or how many fields it has.
fn count(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    let value = ctx.args.to_index_map().values().next().cloned();
    let count = match value {
        Some(Value::List(items)) => items.len(),
        Some(Value::Object(fields)) => fields.len(),
        _ => 0,
    };
    FieldFuture::from_value(Some(Value::from(count)))
}

/// Each of the types has two fields of the next one, and the default of all is `{}`.
const LEVELS: usize = 14;

fn schema(limit: usize) -> Schema {
    let list = |ty| TypeRef::List(Box::new(ty));
    let deep = list(list(list(TypeRef::named_list(TypeRef::INT))));
    let field = |name: &str, argument: InputValue| {
        Field::new(name, TypeRef::named(TypeRef::INT), count).argument(argument)
    };
    let wide = || InputValue::new("it", TypeRef::named("T0"));
    let query = Object::new("Query")
        .field(field("deep", InputValue::new("it", deep)))
        .field(field(
            "objects",
            InputValue::new("it", TypeRef::named_nn_list("Defaults")),
        ))
        .field(field("wide", wide()))
        .field(field("wideByDefault", wide().default_value(value!({}))));
    let subscription = Subscription::new("Subscription").field(
        SubscriptionField::new("wide", TypeRef::named(TypeRef::INT), |_| {
            SubscriptionFieldFuture::new(async {
                Ok(futures_util::stream::iter([Ok(FieldValue::value(1))]))
            })
        })
        .argument(wide()),
    );
    let defaults = InputObject::new("Defaults")
        .field(InputValue::new("id", TypeRef::named(TypeRef::INT)))
        .field(
            InputValue::new("numbers", TypeRef::named_list(TypeRef::INT))
                .default_value(value!([1, 2, 3])),
        );
    let mut builder = Schema::build("Query", None, Some("Subscription"))
        .register(query)
        .register(subscription)
        .register(defaults)
        .limit_input_values(limit);
    for level in 0..LEVELS {
        let mut object = InputObject::new(format!("T{level}"));
        for name in ["a", "b"] {
            object = object.field(if level + 1 == LEVELS {
                InputValue::new(name, TypeRef::named(TypeRef::INT))
            } else {
                InputValue::new(name, TypeRef::named(format!("T{}", level + 1)))
                    .default_value(value!({}))
            });
        }
        builder = builder.register(object);
    }
    builder.finish().unwrap()
}

async fn run(limit: usize, query: &str, variable: Value) -> Response {
    let variables = Variables::from_value(value!({ "it": variable }));
    schema(limit)
        .execute(Request::new(query).variables(variables))
        .await
}

#[track_caller]
fn assert_refused(response: &Response) {
    assert_eq!(response.errors.len(), 1);
    let error = &response.errors[0];
    assert_eq!(error.code, Some(ErrorCode::TooManyInputValues));
    assert_eq!(
        error.message,
        "The arguments of the request take too many values."
    );
    assert_eq!(error.locations().len(), 1);
    assert_ne!(error.locations()[0].line, 0);
}

async fn assert_made(query: &str, variable: Value, made: usize, data: Value) {
    let spare = made - query.len();
    let response = run(spare, query, variable.clone()).await;
    assert_eq!(response.errors, [], "{query}");
    assert_eq!(response.data, data, "{query}");
    assert_refused(&run(spare - 1, query, variable).await);
}

#[tokio::test]
async fn lists_around_single_values_count() {
    let query = "query($it: [[[[Int]]]]) { deep(it: $it) }";
    let numbers = value!((vec![1; 100]));
    assert_made(query, numbers, 300, value!({ "deep": 100 })).await;
}

#[tokio::test]
async fn defaults_of_input_objects_count() {
    let query = "query($it: [Defaults!]!) { objects(it: $it) }";
    let objects = Value::List(vec![value!({ "id": 1 }); 100]);
    // The name of the field, the list and its three numbers.
    assert_made(query, objects, 500, value!({ "objects": 100 })).await;
}

/// All objects but the first are made, each with the name of the field that it is in.
const WIDE: usize = 2 * ((1 << LEVELS) - 2);

#[tokio::test]
async fn defaults_in_defaults_count() {
    let query = "query($it: T0) { wide(it: $it) }";
    assert_made(query, value!({}), WIDE, value!({ "wide": 2 })).await;
}

/// The first object is copied as well then.
#[tokio::test]
async fn the_default_of_an_argument_counts() {
    let query = "{ wideByDefault }";
    // The request has the query itself, and the variable that nothing reads.
    let spare = WIDE + 1 - query.len() - 1;
    let response = run(spare, query, value!(null)).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "wideByDefault": 2 }));
    assert_refused(&run(spare - 1, query, value!(null)).await);
}

#[tokio::test]
async fn defaults_of_a_subscription_count() {
    let first = async |limit| {
        let schema = schema(limit);
        let mut responses = schema.execute_stream("subscription { wide(it: {}) }");
        responses.next().await.unwrap()
    };
    assert_refused(&first(1_000).await);
    let response = first(2 * WIDE).await;
    assert_eq!(response.errors, []);
    assert_eq!(response.data, value!({ "wide": 1 }));
}
