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

fn trim(text: &mut String) {
    text.truncate(text.trim_end().len());
}

struct NotRoot;

impl CustomValidator<String> for NotRoot {
    fn check(&self, value: &String) -> Result<(), InputValueError<String>> {
        if value == "root" {
            return Err(InputValueError::custom("Not this one"));
        }
        Ok(())
    }
}

#[TypeDirective(location = "FieldDefinition")]
fn owner(
    #[graphql(process_with = "trim", validator(max_length = 4, custom = "NotRoot"))] name: String,
    #[graphql(name = "at", validator(list, maximum = 9))] levels: Option<Vec<i32>>,
) {
}

#[cfg(feature = "regex")]
#[TypeDirective(location = "FieldDefinition")]
fn keyed(#[graphql(secret, validator(regex = "^[a-z]+$"))] key: String) {}

/// The argument that is refused, and why.
fn refused_argument(
    applied: Result<registry::MetaDirectiveInvocation, SchemaError>,
) -> (String, String) {
    match applied {
        Err(SchemaError::InvalidDirectiveArgument { at, message }) => (at, message),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_type_directive_changes_its_arguments() {
    #[derive(SimpleObject)]
    struct Query {
        #[graphql(directive = owner::apply("ann   ".to_owned(), Some(vec![1, 9])))]
        a: i32,
        #[graphql(directive = owner::apply("bob".to_owned(), None))]
        b: i32,
    }

    let schema = Schema::new(Query { a: 1, b: 2 }, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert!(
        sdl.contains("a: Int! @owner(name: \"ann\", at: [1, 9])\n"),
        "{sdl}"
    );
    assert!(sdl.contains("b: Int! @owner(name: \"bob\")\n"), "{sdl}");
}

#[test]
fn a_type_directive_checks_its_arguments() {
    let (at, message) = refused_argument(owner::apply("annabel".to_owned(), None));
    assert_eq!(at, "@owner(name:)");
    assert!(
        message.contains("must be less than or equal to 4"),
        "{message}"
    );

    let (at, message) = refused_argument(owner::apply("root ".to_owned(), None));
    assert_eq!(at, "@owner(name:)");
    assert!(message.contains("Not this one"), "{message}");

    let (at, _) = refused_argument(owner::apply("ann".to_owned(), Some(vec![1, 10])));
    assert_eq!(at, "@owner(at:)");
}

#[cfg(feature = "regex")]
#[test]
fn an_error_does_not_tell_a_secret_argument() {
    assert!(keyed::apply("abc".to_owned()).is_ok());
    let (at, message) = refused_argument(keyed::apply("HUNTER2".to_owned()));
    assert_eq!(at, "@keyed(key:)");
    assert!(!message.contains("HUNTER2"), "{message}");
}
