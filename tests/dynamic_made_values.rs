// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The same as `made_values`, for a dynamic schema.

#![cfg(feature = "dynamic-schema")]

use graphql_turbo::{
    ErrorCode, Request, Response, Value, Variables,
    dynamic::{Field, FieldFuture, InputValue, Object, ResolverContext, Schema, TypeRef},
    value,
};

/// How long the first argument is.
fn count(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
    let value = ctx.args.to_index_map().values().next().cloned();
    let count = match value {
        Some(Value::List(items)) => items.len(),
        _ => 0,
    };
    FieldFuture::from_value(Some(Value::from(count)))
}

fn schema(limit: usize) -> Schema {
    let list = |ty| TypeRef::List(Box::new(ty));
    let deep = list(list(list(TypeRef::named_list(TypeRef::INT))));
    let field = |name: &str, argument: InputValue| {
        Field::new(name, TypeRef::named(TypeRef::INT), count).argument(argument)
    };
    let query = Object::new("Query").field(field("deep", InputValue::new("it", deep)));
    Schema::build("Query", None, None)
        .register(query)
        .limit_input_values(limit)
        .finish()
        .unwrap()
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
