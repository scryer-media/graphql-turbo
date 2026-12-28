// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use futures_util::FutureExt;

use super::limits::*;
use crate::{
    BatchRequest, Context, EmptyMutation, EmptySubscription, Error, ErrorCode, Interface,
    LimitKind, Object, Request, Result, Schema, SchemaBuilder, ServerError,
};

struct Query;

#[derive(Interface)]
#[graphql(internal, field(name = "cost", ty = "i32"))]
enum Priced {
    Cheap(Cheap),
    Dear(Dear),
}

struct Cheap;

#[Object(internal)]
impl Cheap {
    #[graphql(complexity = 1)]
    async fn cost(&self) -> i32 {
        1
    }
}

struct Dear;

#[Object(internal)]
impl Dear {
    #[graphql(complexity = 2)]
    async fn cost(&self) -> i32 {
        2
    }
}

#[Object(internal)]
impl Query {
    async fn value(&self) -> i32 {
        1
    }

    async fn nested(&self) -> Self {
        Self
    }

    async fn sum(&self, numbers: Vec<i32>) -> i32 {
        numbers.iter().sum()
    }

    async fn text(&self) -> String {
        "a".repeat(100)
    }

    async fn fails(&self) -> Result<Option<i32>> {
        Err(Error::new("no"))
    }

    async fn priced(&self) -> Priced {
        Priced::Cheap(Cheap)
    }

    async fn looks(&self, ctx: &Context<'_>) -> Option<Self> {
        ctx.look_ahead().field("value").exists();
        None
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

/// The codes and the extensions of all errors that a request has.
fn errors(
    schema: SchemaBuilder<Query, EmptyMutation, EmptySubscription>,
    request: impl Into<Request>,
) -> Vec<(Option<ErrorCode>, String)> {
    let schema = schema.finish().unwrap();
    let response = schema.execute(request).now_or_never().unwrap();
    let errors = response.errors.iter();
    errors.map(|err| (err.code, wire(err))).collect()
}

/// The extensions of an error as they are sent, which are the last thing in it.
fn wire(err: &ServerError) -> String {
    let err = serde_json::to_string(err).unwrap();
    let extensions = err.split_once(r#""extensions":"#);
    extensions
        .map_or("", |(_, last)| last.strip_suffix('}').unwrap())
        .to_owned()
}

/// Each code with a limit, by its kind: a new one does not compile without a case here.
#[test]
fn each_error_has_the_limit_of_its_kind() {
    let nested = "{ nested { nested { value } } }";
    let mut seen = Vec::new();
    for kind in LimitKind::ALL {
        let cases = match kind {
            LimitKind::Complexity => vec![(
                errors(build().limit_complexity(2), nested),
                ErrorCode::QueryTooComplex,
                r#"{"code":"QUERY_TOO_COMPLEX","actual":3,"limit":2}"#,
            )],
            LimitKind::Depth => vec![(
                errors(build().limit_depth(2), nested),
                ErrorCode::QueryTooDeep,
                r#"{"code":"QUERY_TOO_DEEP","actual":3,"limit":2}"#,
            )],
            LimitKind::Aliases => vec![(
                errors(build().limit_aliases(1), "{ a: value b: value }"),
                ErrorCode::AliasLimitExceeded,
                r#"{"code":"ALIAS_LIMIT_EXCEEDED","limit":1}"#,
            )],
            LimitKind::RecursiveDepth => vec![(
                errors(build().limit_recursive_depth(1), nested),
                ErrorCode::RecursionLimitExceeded,
                r#"{"code":"RECURSION_LIMIT_EXCEEDED","limit":1}"#,
            )],
            LimitKind::Selections => vec![(
                errors(build().limit_selections(2), nested),
                ErrorCode::TooManySelections,
                r#"{"code":"TOO_MANY_SELECTIONS","limit":2}"#,
            )],
            LimitKind::DocumentItems => vec![(
                errors(build().limit_document_items(2), nested),
                ErrorCode::TooManyDocumentItems,
                r#"{"code":"TOO_MANY_DOCUMENT_ITEMS","limit":2}"#,
            )],
            LimitKind::Directives => vec![(
                errors(
                    build().limit_directives(1),
                    "{ value @include(if: true) @skip(if: false) }",
                ),
                ErrorCode::DirectiveLimitExceeded,
                r#"{"code":"DIRECTIVE_LIMIT_EXCEEDED","actual":2,"limit":1}"#,
            )],
            LimitKind::NestedDirectives => vec![(
                errors(
                    build().limit_nested_directives(1),
                    "{ nested @a { value @a } }",
                ),
                ErrorCode::TooManyNestedDirectives,
                r#"{"code":"TOO_MANY_NESTED_DIRECTIVES","limit":1}"#,
            )],
            LimitKind::IntrospectionDepth => vec![(
                errors(
                    build().limit_introspection_depth(1),
                    "{ __type(name: \"Query\") { fields { type { fields { name } } } } }",
                ),
                ErrorCode::IntrospectionTooDeep,
                r#"{"code":"INTROSPECTION_TOO_DEEP","limit":1}"#,
            )],
            LimitKind::FieldComparisons => vec![
                (
                    errors(build().limit_field_comparisons(1), "{ value value }"),
                    ErrorCode::TooManyFieldComparisons,
                    r#"{"code":"TOO_MANY_FIELD_COMPARISONS","limit":1}"#,
                ),
                (
                    errors(build().limit_field_comparisons(0), "{ priced { cost } }"),
                    ErrorCode::TooManyComplexityCalculations,
                    r#"{"code":"TOO_MANY_COMPLEXITY_CALCULATIONS","limit":0}"#,
                ),
            ],
            LimitKind::ValidationErrors => vec![(
                errors(build().limit_validation_errors(1), "{ a b }"),
                ErrorCode::TooManyValidationErrors,
                r#"{"code":"TOO_MANY_VALIDATION_ERRORS","limit":1}"#,
            )],
            LimitKind::InputValues => vec![(
                errors(
                    build().limit_input_values(0),
                    Request::new("query($n: [Int!]!) { a: sum(numbers: $n) b: sum(numbers: $n) }")
                        .variables(crate::Variables::from_value(
                            crate::value!({ "n": (vec![1; 1000]) }),
                        )),
                ),
                ErrorCode::TooManyInputValues,
                r#"{"code":"TOO_MANY_INPUT_VALUES","limit":0}"#,
            )],
            LimitKind::ExecutionErrors => vec![(
                errors(build().limit_execution_errors(1), "{ a: fails b: fails }"),
                ErrorCode::TooManyExecutionErrors,
                r#"{"code":"TOO_MANY_EXECUTION_ERRORS","limit":1}"#,
            )],
            LimitKind::ResponseBytes => vec![
                (
                    errors(build().limit_response_bytes(50), "{ text }"),
                    ErrorCode::ResponseTooLarge,
                    r#"{"code":"RESPONSE_TOO_LARGE","limit":50}"#,
                ),
                (
                    vec![looked_at(50)],
                    ErrorCode::TooManyLookaheadSelections,
                    r#"{"code":"TOO_MANY_LOOKAHEAD_SELECTIONS","limit":50}"#,
                ),
            ],
        };
        for (errors, code, expected) in cases {
            assert_eq!(code.limit_kind(), Some(*kind), "{code}");
            let found = errors.iter().find(|(found, _)| *found == Some(code));
            let (_, extensions) = found.unwrap_or_else(|| panic!("{code}: {errors:?}"));
            assert_eq!(extensions, expected);
            seen.push(code);
        }
    }
    for code in ErrorCode::ALL {
        assert_eq!(seen.contains(code), code.limit_kind().is_some(), "{code}");
    }
}

/// The error for selections that were looked at beyond a response of so many bytes, where a
/// resolver does not have to go over a million of them.
fn looked_at(response_bytes: usize) -> (Option<ErrorCode>, String) {
    let limits = Limits {
        looked_at: 0,
        response_bytes,
        ..Limits::default()
    };
    let counters = crate::budget::Counters::default();
    counters.add_looked_at(response_bytes + 1, &limits);
    let err = counters.check(&limits).unwrap_err();
    (err.code, wire(&err))
}

/// The two errors that are about all requests of a batch.
#[test]
fn the_errors_of_a_batch_have_the_limit_of_their_kind() {
    for (schema, code, expected) in [
        (
            build().limit_selections(4).limit_document_items(100),
            ErrorCode::TooManySelections,
            r#"{"code":"TOO_MANY_SELECTIONS","limit":4}"#,
        ),
        (
            build().limit_document_items(5),
            ErrorCode::TooManyDocumentItems,
            r#"{"code":"TOO_MANY_DOCUMENT_ITEMS","limit":5}"#,
        ),
    ] {
        let requests = ["{ a: value b: value }", "{ c: value d: value e: value }"];
        let batch = BatchRequest::Batch(requests.map(Request::new).into());
        let schema = schema.finish().unwrap();
        let responses = schema.execute_batch(batch).now_or_never().unwrap();
        let crate::BatchResponse::Batch(responses) = responses else {
            panic!("one response");
        };
        let [first, second] = &*responses else {
            panic!("{responses:?}");
        };
        assert_eq!(first.errors, []);
        assert_eq!(second.errors.len(), 1);
        assert_eq!(second.errors[0].code, Some(code));
        assert_eq!(wire(&second.errors[0]), expected);
    }
}
