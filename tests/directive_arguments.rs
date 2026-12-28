// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Directives of the schema on the arguments of a directive of operations.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;
use serde::{Deserialize, Serialize, Serializer, ser::Error as _};

struct Nothing;

impl CustomDirective for Nothing {}

/// One that there is no value for.
#[derive(Deserialize)]
struct Never;

impl Serialize for Never {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(S::Error::custom("never"))
    }
}

scalar!(Never);

#[TypeDirective(location = "ArgumentDefinition")]
fn note(text: String) {}

#[TypeDirective(location = "ArgumentDefinition")]
fn refused(value: Never) {}

#[Directive(location = "Field")]
fn trace(
    #[graphql(directive = note::apply("how much".to_owned()))] level: i32,
) -> impl CustomDirective {
    let _ = level;
    Nothing
}

#[Directive(location = "Field")]
fn fails(#[graphql(directive = refused::apply(Never))] level: i32) -> impl CustomDirective {
    let _ = level;
    Nothing
}

#[derive(SimpleObject)]
struct Query {
    a: i32,
}

#[tokio::test]
async fn is_in_the_schema() {
    let schema = Schema::build(Query { a: 1 }, EmptyMutation, EmptySubscription)
        .directive(trace)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert!(
        sdl.contains(r#"directive @trace(level: Int! @note(text: "how much")) on FIELD"#),
        "{sdl}"
    );
    assert!(
        sdl.contains("directive @note(text: String!) on ARGUMENT_DEFINITION"),
        "{sdl}"
    );
    let response = schema.execute("{ a @trace(level: 1) }").await;
    assert_eq!(response.into_result().unwrap().data, value!({ "a": 1 }));
}

#[test]
fn an_error_of_it_is_that_of_the_schema() {
    let error = Schema::build(Query { a: 1 }, EmptyMutation, EmptySubscription)
        .directive(fails)
        .finish()
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(error, SchemaError::InvalidDirectiveArgument { .. }),
        "{error}"
    );
}
