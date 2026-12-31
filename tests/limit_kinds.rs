// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Each limit of a schema: its default, what its setter says, and the safe maximum, with what
//! the report says that a request used of it.

#![cfg(feature = "dynamic-schema")]

use graphql_turbo::{
    AnyExecutor, CustomDirective, Directive, EmptyMutation, EmptySubscription, Executor, LimitKind,
    LimitMode, Request, Response, Schema, Value, Variables,
    dynamic::{self, FieldFuture, FieldValue, InputValue, TypeRef},
    extensions::LimitReport,
    value,
};
use serde_json::json;

use LimitMode::{SafeMax, Strict};

struct Query;

#[graphql_turbo::Object]
impl Query {
    async fn me(&self) -> Query {
        Query
    }

    async fn rows(&self, count: usize) -> Vec<Query> {
        (0..count).map(|_| Query).collect()
    }

    async fn value(&self) -> i32 {
        1
    }

    async fn text(&self, length: usize) -> String {
        "a".repeat(length)
    }

    async fn fails(&self) -> Result<Option<i32>, &'static str> {
        Err("no")
    }

    async fn count(&self, numbers: Vec<i32>) -> usize {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        numbers.len()
    }
}

struct Plain;

impl CustomDirective for Plain {}

#[Directive(location = "Field", repeatable)]
fn plain() -> impl CustomDirective {
    Plain
}

fn query() -> dynamic::Object {
    let int = || TypeRef::named_nn(TypeRef::INT);
    dynamic::Object::new("Query")
        .field(dynamic::Field::new(
            "me",
            TypeRef::named_nn("Query"),
            |_| FieldFuture::Value(Some(FieldValue::owned_any(()))),
        ))
        .field(
            dynamic::Field::new("rows", TypeRef::named_nn_list_nn("Query"), |ctx| {
                FieldFuture::new(async move {
                    let count = ctx.args.try_get("count")?.u64()?;
                    let rows = (0..count).map(|_| FieldValue::owned_any(()));
                    Ok(Some(FieldValue::list(rows)))
                })
            })
            .argument(InputValue::new("count", int())),
        )
        .field(dynamic::Field::new("value", int(), |_| {
            FieldFuture::from_value(Some(value!(1)))
        }))
        .field(
            dynamic::Field::new("text", TypeRef::named_nn(TypeRef::STRING), |ctx| {
                FieldFuture::new(async move {
                    let length = ctx.args.try_get("length")?.u64()?;
                    Ok(Some(Value::from("a".repeat(length as usize))))
                })
            })
            .argument(InputValue::new("length", int())),
        )
        .field(dynamic::Field::new(
            "fails",
            TypeRef::named(TypeRef::INT),
            |_| FieldFuture::new(async { Err::<Option<Value>, _>("no".into()) }),
        ))
        .field(
            dynamic::Field::new("count", int(), |ctx| {
                FieldFuture::new(async move {
                    tokio::task::yield_now().await;
                    let numbers = ctx.args.try_get("numbers")?.list()?.len();
                    Ok(Some(Value::from(numbers)))
                })
            })
            .argument(InputValue::new(
                "numbers",
                TypeRef::named_nn_list_nn(TypeRef::INT),
            )),
        )
}

/// A schema of each kind that reports, on whose builder the same is called.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            Schema::build(Query, EmptyMutation, EmptySubscription)
                .directive(plain)
                .extension(LimitReport::always())
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
            dynamic::Schema::build("Query", None, None)
                .register(query())
                .directive(plain)
                .extension(LimitReport::always())
                $($setters)*
                .finish()
                .unwrap()
                .into_any(),
        ]
    };
}

/// How many items the request for [`LimitKind::InputValues`] has without those that fill it
/// up: the operation, its variable, the list of its type, 101 fields and 101 arguments.
const ITEMS: usize = 205;

/// A request that uses as much of a limit.
fn uses(kind: LimitKind, count: usize) -> Request {
    let nested =
        |levels: usize| format!("{} {{ value }}", "{ me ".repeat(levels)) + &" }".repeat(levels);
    let query = match kind {
        LimitKind::Complexity => format!("{{ {} }}", "value ".repeat(count)),
        LimitKind::Depth => nested(count - 1),
        LimitKind::Aliases => format!("{{ {} }}", "a: value ".repeat(count)),
        LimitKind::RecursiveDepth => nested(count),
        LimitKind::NestedSelections => {
            format!(
                "{}{{ value }}{}",
                "{ ... ".repeat(count),
                " }".repeat(count)
            )
        }
        LimitKind::Selections => {
            let (spreads, fields) = (count / 250, count % 250);
            let fragment = format!("fragment F on Query {{ {} }}", "value ".repeat(249));
            let (spreads, fields) = ("...F ".repeat(spreads), "value ".repeat(fields));
            match count {
                0..250 => format!("{{ {fields} }}"),
                _ => format!("{{ {spreads} {fields} }} {fragment}"),
            }
        }
        LimitKind::DocumentItems => format!("{{ count(numbers: [{}]) }}", "1 ".repeat(count - 3)),
        LimitKind::Directives => format!("{{ value {} }}", "@plain ".repeat(count)),
        LimitKind::NestedDirectives => {
            let (levels, rest) = (count / 16, count % 16);
            let open = format!("{{ me {}", "@plain ".repeat(16)).repeat(levels);
            let last = format!("{{ value {} }}", "@plain ".repeat(rest));
            format!("{open}{last}{}", " }".repeat(levels))
        }
        LimitKind::IntrospectionDepth => {
            let levels = "{ type { fields ".repeat(count - 1);
            let end = " } }".repeat(count - 1);
            format!("{{ __type(name: \"Query\") {{ fields {levels} {{ name }} {end} }} }}")
        }
        // The fields that have the same name, and one for the set that they are in.
        LimitKind::FieldComparisons => format!("{{ {} }}", "value ".repeat(count - 1)),
        LimitKind::ValidationErrors => {
            let unknown = (0..count).map(|at| format!("n{at} "));
            format!("{{ {}}}", unknown.collect::<String>())
        }
        // A list that is read 101 times and is once in the request, whose items are not
        // counted either.
        LimitKind::InputValues | LimitKind::InputReads => {
            let uses = (0..101).map(|at| format!("a{at:03}: count(numbers: $n) "));
            // The list is one of them.
            let values = (count + ITEMS).div_ceil(100);
            let fill = "__typename ".repeat(values * 100 - ITEMS - count);
            let query = format!("query($n: [Int!]!) {{ {}{fill}}}", uses.collect::<String>());
            let variables = value!({ "n": (vec![1; values - 1]) });
            return Request::new(query).variables(Variables::from_value(variables));
        }
        LimitKind::ExecutionErrors => format!("{{ rows(count: {count}) {{ fails }} }}"),
        // As many as there are in `{"text":""}`.
        LimitKind::ResponseBytes => format!("{{ text(length: {}) }}", count - 11),
        kind => panic!("a request for {kind:?} is missing"),
    };
    Request::new(query)
}

fn report(response: &Response) -> serde_json::Value {
    serde_json::to_value(&response.extensions["limits"]).unwrap()
}

/// Schemas on whose builders the setter for this limit is called.
fn limited(kind: LimitKind, limit: usize) -> [AnyExecutor; 2] {
    match kind {
        LimitKind::Complexity => both!(.limit_complexity(limit)),
        LimitKind::Depth => both!(.limit_depth(limit)),
        LimitKind::Aliases => both!(.limit_aliases(limit)),
        LimitKind::RecursiveDepth => both!(.limit_recursive_depth(limit)),
        LimitKind::NestedSelections => both!(.limit_nested_selections(limit)),
        LimitKind::Selections => both!(.limit_selections(limit)),
        LimitKind::DocumentItems => both!(.limit_document_items(limit)),
        LimitKind::Directives => both!(.limit_directives(limit)),
        LimitKind::NestedDirectives => both!(.limit_nested_directives(limit)),
        LimitKind::IntrospectionDepth => both!(.limit_introspection_depth(limit)),
        LimitKind::FieldComparisons => both!(.limit_field_comparisons(limit)),
        LimitKind::ValidationErrors => both!(.limit_validation_errors(limit)),
        LimitKind::InputValues => both!(.limit_input_values(limit)),
        LimitKind::InputReads => both!(.limit_input_reads(limit)),
        LimitKind::ExecutionErrors => both!(.limit_execution_errors(limit)),
        LimitKind::ResponseBytes => both!(.limit_response_bytes(limit)),
        kind => panic!("a setter for {kind:?} is missing"),
    }
}

/// Whether the request had room, with the numbers in its report, or the limit in its error.
#[track_caller]
fn check(kind: LimitKind, count: usize, limit: usize, response: &Response) {
    let past = response.errors.iter().find_map(|err| {
        let is_it = err.code.and_then(|code| code.limit_kind()) == Some(kind);
        is_it.then(|| serde_json::to_value(err).unwrap()["extensions"]["limit"].clone())
    });
    if count > limit {
        assert_eq!(past, Some(json!(limit)), "{kind:?} {count}");
        return;
    }
    assert_eq!(past, None, "{kind:?} {count}");
    match kind {
        // A request with an error like these does not run.
        LimitKind::ValidationErrors => assert_eq!(response.errors.len(), count),
        LimitKind::ExecutionErrors => assert_eq!(response.errors.len(), count),
        _ => assert_eq!(response.errors, [], "{kind:?} {count}"),
    }
    if kind != LimitKind::ValidationErrors {
        let limit = Some(limit).filter(|limit| *limit != usize::MAX);
        let expected = json!({ "used": count, "limit": limit });
        assert_eq!(
            report(response)["used"][kind.as_str()],
            expected,
            "{kind:?}"
        );
    }
}

/// A strict request has as much as the setter says, and one with the safe maximum has more.
#[tokio::test]
async fn each_limit_is_what_its_setter_says() {
    for kind in LimitKind::ALL.iter().copied() {
        let limit = match kind {
            LimitKind::IntrospectionDepth => 1,
            LimitKind::ResponseBytes => 100,
            _ => 5,
        };
        for schema in limited(kind, limit) {
            for count in [limit, limit + 1] {
                let strict = schema.execute(uses(kind, count)).await;
                check(kind, count, limit, &strict);

                let request = uses(kind, count).limit_mode(SafeMax);
                let free = schema.execute(request).await;
                if kind == LimitKind::ValidationErrors {
                    check(kind, count, 100_000, &free);
                    continue;
                }
                let report = report(&free);
                assert_eq!(report["used"][kind.as_str()]["used"], count, "{kind:?}");
                // That of the error of the strict request.
                let mut codes = strict.errors.iter().filter_map(|err| err.code);
                let code = codes.next().map(|code| code.as_str());
                let past = json!([{
                    "limit": kind.as_str(),
                    "code": code,
                    "configured": limit,
                    "used": count,
                }]);
                let expected = if count > limit { past } else { json!([]) };
                assert_eq!(report["wouldRefuse"], expected, "{kind:?}");
            }
        }
    }
}

#[tokio::test]
async fn each_limit_has_a_default() {
    for kind in LimitKind::ALL.iter().copied() {
        let (schemas, limit) = match kind {
            LimitKind::Complexity | LimitKind::Aliases => (both!(), usize::MAX),
            LimitKind::Depth => (both!(), usize::MAX),
            LimitKind::RecursiveDepth => (both!(), 32),
            LimitKind::NestedSelections => (both!(), 128),
            LimitKind::Selections | LimitKind::DocumentItems => (both!(), 50_000),
            LimitKind::Directives => (both!(), 32),
            LimitKind::NestedDirectives => (both!(), 64),
            LimitKind::IntrospectionDepth => (both!(), 2),
            // It takes a document that is as large.
            LimitKind::FieldComparisons => {
                let schemas = both!(.limit_document_items(1_000_002).limit_selections(1_000_002));
                (schemas, 1_000_000)
            }
            LimitKind::ValidationErrors => (both!(), 100),
            LimitKind::InputValues => (both!(), 250_000),
            // The resolvers hold all of them at once.
            LimitKind::InputReads => (both!(.limit_input_values(usize::MAX)), 10_000_000),
            LimitKind::ExecutionErrors => (both!(), 10_000),
            LimitKind::ResponseBytes => (both!(), 64 * 1024 * 1024),
            kind => panic!("the default of {kind:?} is missing"),
        };
        let counts = match kind {
            LimitKind::Depth => vec![33],
            LimitKind::Complexity | LimitKind::Aliases => vec![10_000],
            _ => vec![limit, limit + 1],
        };
        for schema in schemas {
            for count in &counts {
                let response = schema.execute(uses(kind, *count)).await;
                check(kind, *count, limit, &response);
            }
        }
    }
}

/// The safe maximum is there whatever the setter says, unless that is more.
#[tokio::test]
async fn the_larger_of_each_setter_and_its_safe_maximum() {
    for kind in LimitKind::ALL.iter().copied() {
        let safe_max = match kind {
            LimitKind::Complexity | LimitKind::Depth | LimitKind::Aliases => None,
            LimitKind::Directives | LimitKind::IntrospectionDepth => None,
            LimitKind::RecursiveDepth => Some(32),
            LimitKind::NestedSelections => Some(128),
            LimitKind::Selections | LimitKind::ExecutionErrors => Some(500_000),
            LimitKind::DocumentItems => Some(1_000_000),
            LimitKind::NestedDirectives => Some(64),
            LimitKind::FieldComparisons => Some(10_000_000),
            LimitKind::ValidationErrors => Some(100_000),
            LimitKind::InputValues => Some(10_000_000),
            LimitKind::InputReads => Some(400_000_000),
            LimitKind::ResponseBytes => Some(256 * 1024 * 1024),
            kind => panic!("the safe maximum of {kind:?} is missing"),
        };
        let more = safe_max.unwrap_or(1_000) + 1;
        let setters = match kind {
            // These cannot be more than the safe maximum, unless the stack grows.
            LimitKind::RecursiveDepth if !cfg!(feature = "grow-stack") => {
                [(20, safe_max), (32, safe_max)]
            }
            LimitKind::RecursiveDepth => [(200, Some(200)), (256, Some(256))],
            LimitKind::NestedSelections if !cfg!(feature = "grow-stack") => {
                [(100, safe_max), (128, safe_max)]
            }
            _ => [
                (500, safe_max.map(|max| max.max(500))),
                (more, safe_max.map(|_| more)),
            ],
        };
        for (setter, expected) in setters {
            for schema in limited(kind, setter) {
                for (mode, limit) in [(Strict, Some(setter)), (SafeMax, expected)] {
                    let response = schema
                        .execute(Request::new("{ value }").limit_mode(mode))
                        .await;
                    let report = report(&response);
                    assert_eq!(
                        report["used"][kind.as_str()]["limit"],
                        json!(limit),
                        "{kind:?} {mode:?}"
                    );
                }
            }
        }
    }
}

/// Those that take a document or a response of a size that a test can have.
#[tokio::test]
async fn a_request_is_refused_beyond_the_safe_maximum() {
    for (kind, limit) in [
        (LimitKind::RecursiveDepth, 32),
        (LimitKind::NestedSelections, 128),
        (LimitKind::NestedDirectives, 64),
        (LimitKind::Selections, 500_000),
        (LimitKind::DocumentItems, 1_000_000),
        (LimitKind::ValidationErrors, 100_000),
        (LimitKind::ExecutionErrors, 500_000),
    ] {
        for schema in limited(kind, 1) {
            for count in [limit, limit + 1] {
                let request = uses(kind, count).limit_mode(SafeMax);
                check(kind, count, limit, &schema.execute(request).await);
            }
        }
    }
    for (kind, count) in [
        (LimitKind::Directives, 60),
        (LimitKind::IntrospectionDepth, 12),
    ] {
        for schema in limited(kind, 1) {
            let request = uses(kind, count).limit_mode(SafeMax);
            check(kind, count, usize::MAX, &schema.execute(request).await);
        }
    }
}
