// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::Arc;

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
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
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

/// Has a schema other limits for one of the modes, which the setters cannot say for the
/// largest ones, and not once there are requests.
pub(crate) fn set_limits<Q, M, S>(schema: &mut Schema<Q, M, S>, mode: LimitMode, limits: Limits) {
    let schema = Arc::get_mut(&mut schema.0).expect("no other has the schema");
    let env = Arc::get_mut(&mut schema.env.0).expect("no request runs");
    *env.limits_of_mut(mode) = limits;
}

/// The codes and the extensions of all errors that a request has.
fn errors(
    schema: SchemaBuilder<Query, EmptyMutation, EmptySubscription>,
    request: impl Into<Request>,
) -> Vec<(Option<ErrorCode>, String)> {
    let schema = schema.finish().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    let response = runtime.unwrap().block_on(schema.execute(request));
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
                r#"{"code":"ALIAS_LIMIT_EXCEEDED","actual":2,"limit":1}"#,
            )],
            LimitKind::RecursiveDepth => vec![(
                errors(build().limit_recursive_depth(1), nested),
                ErrorCode::RecursionLimitExceeded,
                r#"{"code":"RECURSION_LIMIT_EXCEEDED","limit":1}"#,
            )],
            LimitKind::NestedSelections => vec![(
                errors(
                    build().limit_nested_selections(1),
                    "{ nested { ... { value } } }",
                ),
                ErrorCode::TooManyNestedSelections,
                r#"{"code":"TOO_MANY_NESTED_SELECTIONS","limit":1}"#,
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
                r#"{"code":"TOO_MANY_NESTED_DIRECTIVES","actual":2,"limit":1}"#,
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
            LimitKind::InputReads => vec![(
                errors(
                    build().limit_input_reads(1),
                    Request::new("query($n: [Int!]!) { a: sum(numbers: $n) b: sum(numbers: $n) }")
                        .variables(crate::Variables::from_value(
                            crate::value!({ "n": (vec![1; 1000]) }),
                        )),
                ),
                ErrorCode::TooManyInputReads,
                r#"{"code":"TOO_MANY_INPUT_READS","limit":1}"#,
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

/// Those of a schema that says nothing. A new one does not compile without a number here.
#[test]
fn the_default_of_each_limit() {
    for kind in LimitKind::ALL {
        let expected = match kind {
            LimitKind::Complexity | LimitKind::Depth | LimitKind::Aliases => None,
            LimitKind::RecursiveDepth => Some(32),
            LimitKind::NestedSelections => Some(128),
            LimitKind::Selections => Some(50_000),
            LimitKind::DocumentItems => Some(50_000),
            LimitKind::Directives => Some(32),
            LimitKind::NestedDirectives => Some(64),
            LimitKind::IntrospectionDepth => Some(2),
            LimitKind::FieldComparisons => Some(1_000_000),
            LimitKind::ValidationErrors => Some(100),
            LimitKind::InputValues => Some(250_000),
            LimitKind::InputReads => Some(100_000_000),
            LimitKind::ExecutionErrors => Some(10_000),
            LimitKind::ResponseBytes => Some(64 * 1024 * 1024),
        };
        assert_eq!(Limits::default().of(*kind), expected, "{kind:?}");
    }
    assert_eq!(Limits::default().waiting, 2_048);
}

/// Each limit by its kind: a new one does not compile without a number here.
#[test]
fn the_safe_max_of_each_limit() {
    for kind in LimitKind::ALL {
        let expected = match kind {
            LimitKind::Complexity | LimitKind::Depth | LimitKind::Aliases => None,
            LimitKind::RecursiveDepth => Some(32),
            LimitKind::NestedSelections => Some(128),
            LimitKind::Selections => Some(500_000),
            LimitKind::DocumentItems => Some(1_000_000),
            LimitKind::Directives | LimitKind::IntrospectionDepth => Some(usize::MAX),
            LimitKind::NestedDirectives => Some(64),
            LimitKind::FieldComparisons => Some(10_000_000),
            LimitKind::ValidationErrors => Some(100_000),
            LimitKind::InputValues => Some(10_000_000),
            LimitKind::InputReads => Some(usize::MAX),
            LimitKind::ExecutionErrors => Some(500_000),
            LimitKind::ResponseBytes => Some(256 * 1024 * 1024),
        };
        assert_eq!(Limits::SAFE_MAX.of(*kind), expected, "{kind:?}");
        // None is less than its default.
        let of_defaults = Limits::default().or_safe_max().of(*kind);
        assert_eq!(of_defaults, expected, "{kind:?}");
    }
}

/// Limits that are the same number for all, also for what is not a limit of a request.
fn all(number: u32) -> Limits {
    let size = number as usize;
    Limits {
        errors: size,
        comparisons: size,
        recursive_depth: size,
        nested_selections: size,
        selections: size,
        document_items: size,
        introspection_depth: size,
        execution_errors: size,
        input_values: size,
        input_reads: size,
        response_bytes: size,
        directives: size,
        nested_directives: size,
        waiting: size,
        held: size,
        ahead: size,
        looked_at: number,
        walk_least: size,
        walk_per_entry: size,
        exempt_introspection: false,
        #[cfg(feature = "incremental-delivery")]
        label_bytes: size,
        aliases: Some(size),
        complexity: Some(size),
        depth: Some(size),
        input: crate::int_width::InputRules::DEFAULT,
    }
}

#[test]
fn the_larger_of_a_limit_and_its_safe_max_holds() {
    const MOST: u32 = u32::MAX;
    for number in [0, 1, MOST] {
        let limits = all(number).or_safe_max();
        for kind in LimitKind::ALL {
            let expected = match kind {
                LimitKind::Complexity | LimitKind::Depth | LimitKind::Aliases => None,
                LimitKind::Directives | LimitKind::IntrospectionDepth => Some(usize::MAX),
                LimitKind::InputReads => Some(usize::MAX),
                _ if number == MOST => Some(MOST as usize),
                _ => Limits::SAFE_MAX.of(*kind),
            };
            assert_eq!(limits.of(*kind), expected, "{kind:?} {number}");
        }
        // These are not limits that a request is refused for.
        let size = number as usize;
        assert_eq!(limits.waiting, size);
        assert_eq!(limits.ahead, size);
        assert_eq!(limits.looked_at, number);
        assert_eq!(limits.walk_least, size);
        assert_eq!(limits.walk_per_entry, size);
    }
}

/// The codes and messages of the errors with the largest safe limits.
fn at_the_safe_max(query: &str) -> Vec<(Option<ErrorCode>, String)> {
    let schema = build().finish().unwrap();
    let request = Request::new(query).limit_mode(LimitMode::SafeMax);
    let response = schema.execute(request).now_or_never().unwrap();
    let errors = response.errors.into_iter();
    errors.map(|err| (err.code, err.message)).collect()
}

fn levels(count: usize) -> String {
    format!(
        "{}{{ value }}{}",
        "{ nested ".repeat(count),
        " }".repeat(count)
    )
}

#[test]
fn what_is_on_the_stack_is_refused_beyond_the_safe_max() {
    let refused = |code, message: &str| vec![(Some(code), message.to_owned())];

    assert_eq!(at_the_safe_max(&levels(32)), []);
    let too_deep = refused(
        ErrorCode::RecursionLimitExceeded,
        "The recursion depth of the query cannot be greater than `32`",
    );
    assert_eq!(at_the_safe_max(&levels(33)), too_deep);
    assert_eq!(at_the_safe_max(&levels(128)), too_deep);
    let nested = refused(
        ErrorCode::TooManyNestedSelections,
        "The selection sets of the query cannot be nested deeper than `128`",
    );
    assert_eq!(at_the_safe_max(&levels(129)), nested);
    assert_eq!(at_the_safe_max(&levels(10_000)), nested);
    let inline = |count: usize| {
        format!(
            "{}{{ value }}{}",
            "{ ... ".repeat(count),
            " }".repeat(count)
        )
    };
    assert_eq!(at_the_safe_max(&inline(128)), []);
    assert_eq!(at_the_safe_max(&inline(129)), nested);

    // No schema has this directive, which is what the error is for if there are not too
    // many.
    let around = |count: usize| {
        let codes = at_the_safe_max(&format!(
            "{{ nested {} {{ value {} }} }}",
            "@a ".repeat(32),
            "@a ".repeat(count - 32)
        ));
        codes.into_iter().map(|(code, _)| code).collect::<Vec<_>>()
    };
    assert_eq!(around(64), [Some(ErrorCode::ValidationFailed); 64]);
    assert_eq!(around(65), [Some(ErrorCode::TooManyNestedDirectives)]);
}

#[test]
fn a_fragment_that_spreads_itself_has_its_error_at_the_safe_max() {
    let cycle = "Cannot spread fragment \"F\"".to_owned();
    assert_eq!(
        at_the_safe_max("{ ...F } fragment F on Query { nested { ...F } }"),
        [(Some(ErrorCode::ValidationFailed), cycle.clone())]
    );
    assert_eq!(
        at_the_safe_max("{ ...F } fragment F on Query { ...F }"),
        [(Some(ErrorCode::ValidationFailed), cycle)]
    );
}

/// No limit of a schema is for what a request is read from.
#[test]
fn how_deep_json_may_be_does_not_depend_on_a_mode() {
    let read = |levels: usize| {
        let text = format!("{{\"v\":{}{}}}", "[".repeat(levels), "]".repeat(levels));
        crate::json::from_str::<Request>(&format!("{{\"query\":\"\",\"variables\":{text}}}"))
            .map_err(|err| err.to_string())
    };
    // The request and the variables are two more.
    assert!(read(125).is_ok());
    let err = read(126).unwrap_err();
    assert!(err.starts_with("JSON is nested too deep"), "{err}");
}

/// With the setting, what is below the two fields costs nothing, and all else costs what it
/// does without.
#[test]
fn a_query_cannot_hide_its_costs_behind_introspection() {
    const TYPES: &str = "__schema { types { fields { type { name } } } }";
    let costs = |query: &str| {
        let actual = |builder: SchemaBuilder<_, _, _>| {
            let errors = errors(builder.exempt_introspection(), query);
            let (_, actual) = errors[0].1.split_once(r#""actual":"#).unwrap();
            let digits = actual.split(',').next().unwrap();
            digits.parse::<usize>().unwrap()
        };
        (
            actual(build().limit_depth(0)),
            actual(build().limit_complexity(0)),
        )
    };
    for (query, expected) in [
        (format!("{{ {TYPES} }}"), (1, 1)),
        (
            r#"{ __type(name: "Query") { fields { name } } }"#.to_owned(),
            (1, 1),
        ),
        // Each time it is there it costs one.
        (format!("{{ a: {TYPES} b: {TYPES} }}"), (1, 2)),
        (format!("{{ ... on Query {{ {TYPES} }} }}"), (1, 1)),
        (
            format!("{{ nested {{ nested {{ value }} }} {TYPES} }}"),
            (3, 4),
        ),
        (
            format!("{{ {TYPES} nested {{ nested {{ value }} }} }}"),
            (3, 4),
        ),
        // The type of the root is that of `nested` as well, and there it counts in full.
        (format!("{{ nested {{ {TYPES} }} }}"), (6, 6)),
        // So it does in a fragment, wherever that was met first.
        (
            format!("{{ ...F nested {{ ...F }} }} fragment F on Query {{ {TYPES} }}"),
            (6, 7),
        ),
        (
            format!("{{ nested {{ ...F }} ...F }} fragment F on Query {{ {TYPES} }}"),
            (6, 7),
        ),
    ] {
        assert_eq!(costs(&query), expected, "{query}");
    }
}

/// The setting is for the depth and the complexity alone.
#[test]
fn introspection_that_is_exempt_has_the_other_limits() {
    let types = "{ __schema { types { fields { type { fields { name } } } } } }";
    for (builder, code) in [
        (
            build().limit_introspection_depth(1),
            ErrorCode::IntrospectionTooDeep,
        ),
        (build().limit_selections(5), ErrorCode::TooManySelections),
        (
            build().limit_recursive_depth(4),
            ErrorCode::RecursionLimitExceeded,
        ),
        (
            build().limit_response_bytes(100),
            ErrorCode::ResponseTooLarge,
        ),
    ] {
        let builder = builder.limit_depth(1).limit_complexity(1);
        let errors = errors(builder.exempt_introspection(), types);
        assert_eq!(errors[0].0, Some(code));
    }
}

#[cfg(feature = "dynamic-schema")]
#[test]
fn a_dynamic_schema_can_exempt_introspection() {
    use crate::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    let answer = |is_exempt: bool| {
        let value = Field::new("value", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Ok(Some(FieldValue::value(1))) })
        });
        let mut builder = Schema::build("Query", None, None)
            .register(Object::new("Query").field(value))
            .limit_depth(2);
        if is_exempt {
            builder = builder.exempt_introspection();
        }
        let query = "{ __schema { queryType { name } } }";
        let schema = builder.finish().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        runtime.unwrap().block_on(schema.execute(query))
    };
    assert_eq!(answer(false).errors[0].code, Some(ErrorCode::QueryTooDeep));
    let data = crate::value!({ "__schema": { "queryType": { "name": "Query" } } });
    assert_eq!(answer(true).data, data);
}
