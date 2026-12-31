// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextValidation,
    },
    parser::{parse_query, types::ExecutableDocument},
    *,
};

struct Query;

#[Object]
impl Query {
    async fn double(&self, n: i32) -> i32 {
        n * 2
    }

    async fn name(&self) -> &str {
        "query"
    }
}

fn schema() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription).document_cache(DocumentCacheOptions {
        entries: 2,
        ..Default::default()
    })
}

#[tokio::test]
async fn test_repeated_query_uses_new_variables() {
    let schema = schema().finish().unwrap();
    let query = "query($n: Int!, $skip: Boolean!) { double(n: $n) name @skip(if: $skip) }";
    for (n, skip) in [(1, false), (2, true), (3, false)] {
        let data = schema
            .execute(
                Request::new(query)
                    .variables(Variables::from_value(value!({ "n": n, "skip": skip }))),
            )
            .await
            .into_result()
            .unwrap()
            .data;
        let expected = if skip {
            value!({ "double": n * 2 })
        } else {
            value!({ "double": n * 2, "name": "query" })
        };
        assert_eq!(data, expected);
    }
}

#[tokio::test]
async fn test_repeated_query_still_checks_variables() {
    let schema = schema().finish().unwrap();
    let query = "query($n: Int!) { double(n: $n) }";
    let run = |n: Value| {
        schema.execute(Request::new(query).variables(Variables::from_value(value!({ "n": n }))))
    };
    assert!(run(value!(1)).await.is_ok());
    let first = schema_without_cache()
        .execute(Request::new(query).variables(Variables::from_value(value!({ "n": "x" }))))
        .await
        .errors;
    assert!(!first.is_empty());
    assert_eq!(run(value!("x")).await.errors, first);
    assert!(run(value!(2)).await.is_ok());
}

fn schema_without_cache() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

#[tokio::test]
async fn test_invalid_query_stays_invalid() {
    let schema = schema().limit_depth(1).finish().unwrap();
    for query in ["{ missing }", "{ name", "{ __schema { types { name } } }"] {
        let first = schema.execute(query).await.errors;
        assert!(!first.is_empty(), "{query}");
        assert_eq!(schema.execute(query).await.errors, first, "{query}");
    }
}

#[tokio::test]
async fn test_operation_name_picks_from_a_remembered_document() {
    let schema = schema().finish().unwrap();
    let query = "query A { double(n: 1) } query B { double(n: 2) }";
    for (name, expected) in [("A", 2), ("B", 4), ("A", 2)] {
        let data = schema
            .execute(Request::new(query).operation_name(name))
            .await
            .into_result()
            .unwrap()
            .data;
        assert_eq!(data, value!({ "double": expected }));
    }
}

#[tokio::test]
async fn test_extensions_see_every_document() {
    struct Count(Arc<AtomicUsize>);

    impl ExtensionFactory for Count {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Count(self.0.clone()))
        }
    }

    impl Extension for Count {
        fn parse_query<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            query: &'a str,
            variables: &'a Variables,
            next: NextParseQuery<'a>,
        ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                next.run(ctx, query, variables).await
            })
        }
    }

    let count = Arc::new(AtomicUsize::new(0));
    let schema = schema().extension(Count(count.clone())).finish().unwrap();
    for _ in 0..3 {
        assert!(schema.execute("{ name }").await.is_ok());
    }
    assert_eq!(count.load(Ordering::Relaxed), 3);
}

/// Puts another document in the place of the one that was parsed, for as long as
/// there is one.
struct Replace(Arc<Mutex<Option<&'static str>>>);

impl ExtensionFactory for Replace {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Replace(self.0.clone()))
    }
}

impl Extension for Replace {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            let other = *self.0.lock().unwrap();
            Ok(match other {
                Some(other) => Arc::new(parse_query(other)?),
                None => document,
            })
        })
    }
}

#[tokio::test]
async fn test_a_replaced_document_does_not_vouch_for_the_query() {
    let replacement = Arc::new(Mutex::new(Some("{ name }")));
    let schema = schema()
        .extension(Replace(replacement.clone()))
        .finish()
        .unwrap();
    let query = "{ missing }";
    let replaced = schema.execute(query).await.into_result().unwrap();
    assert_eq!(replaced.data, value!({ "name": "query" }));

    *replacement.lock().unwrap() = None;
    let expected = schema_without_cache().execute(query).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute(query).await.errors, expected);
}

#[tokio::test]
async fn test_a_replacement_for_a_remembered_document_is_checked() {
    let replacement = Arc::new(Mutex::new(None));
    let schema = schema()
        .extension(Replace(replacement.clone()))
        .finish()
        .unwrap();
    assert!(schema.execute("{ name }").await.is_ok());

    let other = "{ missing }";
    *replacement.lock().unwrap() = Some(other);
    let expected = schema_without_cache().execute(other).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute("{ name }").await.errors, expected);
}

#[tokio::test]
async fn test_a_document_that_skipped_the_rules_is_not_remembered() {
    /// Answers for the rules, for as long as it is on.
    struct Trust(Arc<AtomicBool>);

    impl ExtensionFactory for Trust {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(Trust(self.0.clone()))
        }
    }

    impl Extension for Trust {
        fn validation<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            next: NextValidation<'a>,
        ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    return Ok(ValidationResult {
                        cache_control: CacheControl::default(),
                        complexity: 0,
                        depth: 0,
                        selections: 0,
                    });
                }
                next.run(ctx).await
            })
        }
    }

    let trust = Arc::new(AtomicBool::new(true));
    let schema = schema().extension(Trust(trust.clone())).finish().unwrap();
    let query = "{ name missing }";
    schema.execute(query).await;

    trust.store(false, Ordering::Relaxed);
    let expected = schema_without_cache().execute(query).await.errors;
    assert!(!expected.is_empty());
    assert_eq!(schema.execute(query).await.errors, expected);
}

#[tokio::test]
async fn test_repeated_query_uses_variable_defaults() {
    let schema = schema().finish().unwrap();
    let query = "
        query A($skip: Boolean = true) { double(n: 1) name @skip(if: $skip) }
        query B($skip: Boolean = false) { double(n: 1) name @skip(if: $skip) }
    ";
    let short = value!({ "double": 2 });
    let long = value!({ "double": 2, "name": "query" });
    for (operation, variables, expected) in [
        ("A", value!({}), &short),
        ("B", value!({}), &long),
        ("A", value!({ "skip": false }), &long),
        ("B", value!({ "skip": true }), &short),
        ("A", value!({}), &short),
        ("B", value!({}), &long),
    ] {
        let data = schema
            .execute(
                Request::new(query)
                    .operation_name(operation)
                    .variables(Variables::from_value(variables)),
            )
            .await
            .into_result()
            .unwrap()
            .data;
        assert_eq!(&data, expected);
    }
}

/// The value of a variable fits its type, and then the type fits where it is used.
/// Only null may not, and what is in a scalar.
#[tokio::test]
async fn test_repeated_query_with_a_value_that_does_not_fit() {
    struct Even;

    #[Scalar]
    impl ScalarType for Even {
        fn parse(value: Value) -> InputValueResult<Self> {
            if value == value!({ "n": 1 }) {
                return Err("odd".into());
            }
            Ok(Even)
        }

        fn to_value(&self) -> Value {
            Value::Null
        }
    }

    #[derive(InputObject)]
    struct Input {
        n: i32,
        #[graphql(default = 7)]
        m: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn n(&self, n: i32) -> i32 {
            n
        }

        async fn sum(&self, input: Input) -> i32 {
            input.n + input.m
        }

        async fn len(&self, list: Vec<i32>) -> usize {
            list.len()
        }

        async fn even(&self, even: Even) -> bool {
            let _ = even;
            true
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 9,
            ..Default::default()
        })
        .finish()
        .unwrap();
    for (query, good, bad) in [
        ("query($n: Int = 1) { n(n: $n) }", value!(2), Value::Null),
        (
            "query($n: Int = 1) { sum(input: { n: $n }) }",
            value!(2),
            Value::Null,
        ),
        (
            "query($n: Int) { sum(input: { n: 1, m: $n }) }",
            value!(2),
            Value::Null,
        ),
        (
            "query($n: Int = 1) { len(list: [1, $n]) }",
            value!(2),
            Value::Null,
        ),
        (
            "query($n: Int = 1) { ...F } fragment F on Query { n(n: $n) }",
            value!(2),
            Value::Null,
        ),
        (
            "query($n: Int!) { even(even: { n: $n }) }",
            value!(2),
            value!(1),
        ),
    ] {
        let ask = |value: &Value| {
            let variables = Variables::from_value(value!({ "n": (value.clone()) }));
            schema.execute(Request::new(query).variables(variables))
        };
        for _ in 0..3 {
            assert_eq!(ask(&good).await.errors, [], "{query}");
            let errors = ask(&bad).await.errors;
            assert_eq!(errors.len(), 1, "{query}");
            assert_eq!(errors[0].code, Some(ErrorCode::BadUserInput), "{query}");
            // Null where it does not fit is an error of the field.
            assert_eq!(errors[0].path().is_empty(), bad != Value::Null, "{query}");
        }
    }
}

#[cfg(not(feature = "persisted-queries"))]
#[tokio::test]
async fn a_hash_alone_needs_the_feature() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let mut request = Request::new("");
    request.extensions.insert(
        "persistedQuery".to_string(),
        value!({ "version": 1, "sha256Hash": "00" }),
    );
    let response = schema.execute(request).await;
    assert_eq!(response.errors.len(), 1);
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::PersistedQueryNotSupported)
    );
}

/// A variable that may be null fits a condition if it has a default, but the null
/// that a request gives for it is no condition.
#[tokio::test]
async fn a_condition_that_is_null_is_an_error() {
    let schema = schema().finish().unwrap();
    let query = "query A($on: Boolean = true) { name @include(if: $on) ...F } \
                 query B($on: Boolean = true) { name @skip(if: $on) } \
                 fragment F on Query { again: name @skip(if: $on) }";
    let request = |name: &str, variables: &str| {
        let variables: Variables = serde_json::from_str(variables).unwrap();
        Request::new(query)
            .operation_name(name)
            .variables(variables)
    };
    // The second time the document is known.
    for _ in 0..2 {
        for (name, variables, data) in [
            ("A", "{}", value!({ "name": "query" })),
            ("A", r#"{ "on": false }"#, value!({ "again": "query" })),
            ("B", r#"{ "on": true }"#, value!({})),
            ("B", r#"{ "on": false }"#, value!({ "name": "query" })),
        ] {
            let response = schema.execute(request(name, variables)).await;
            assert_eq!(response.into_result().unwrap().data, data, "{name}");
        }
        for (name, directive) in [("A", "include"), ("B", "skip")] {
            let response = schema.execute(request(name, r#"{ "on": null }"#)).await;
            let message = format!("The argument \"if\" of \"@{directive}\" must not be null.");
            assert_eq!(response.errors[0].message, message);
            assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
        }
    }
}

/// Every value that the variable of a condition may have. Only without the rules may one
/// be left out that has no default: then it is as if it were false.
#[tokio::test]
async fn the_variable_of_a_condition() {
    let query = |ty: &str| {
        format!("query($on: {ty}) {{ a: name @include(if: $on) b: name @skip(if: $on) }}")
    };
    let run = async |schema: &Schema<_, _, _>, ty: &str, variables: Value| {
        let request = Request::new(query(ty)).variables(Variables::from_value(variables));
        schema.execute(request).await
    };
    let (yes, no) = (value!({ "a": "query" }), value!({ "b": "query" }));
    for mode in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = schema().validation_mode(mode).finish().unwrap();
        // The second time the document is known.
        for _ in 0..2 {
            for ty in ["Boolean!", "Boolean = true", "Boolean = false"] {
                for (value, data) in [(true, &yes), (false, &no)] {
                    let response = run(&schema, ty, value!({ "on": value })).await;
                    assert_eq!(response.into_result().unwrap().data, *data, "{ty}");
                }
            }
            for (ty, data) in [("Boolean = true", &yes), ("Boolean = false", &no)] {
                let left_out = run(&schema, ty, value!({})).await;
                assert_eq!(left_out.into_result().unwrap().data, *data, "{ty}");
                let null = run(&schema, ty, value!({ "on": null })).await;
                let message = "The argument \"if\" of \"@include\" must not be null.";
                assert_eq!(null.errors[0].message, message);
            }
            for (variables, message) in [
                (
                    value!({}),
                    "Variable \"$on\" of the required type \"Boolean!\" was not provided.",
                ),
                (
                    value!({ "on": null }),
                    "Variable \"$on\" of the type \"Boolean!\" must not be null.",
                ),
            ] {
                let response = run(&schema, "Boolean!", variables).await;
                assert_eq!(response.errors[0].message, message);
            }
            let left_out = run(&schema, "Boolean", value!({})).await;
            match mode {
                ValidationMode::Strict => {
                    assert_eq!(left_out.data, Value::Null);
                    assert_eq!(left_out.errors[0].code, Some(ErrorCode::ValidationFailed));
                }
                ValidationMode::Fast => assert_eq!(left_out.into_result().unwrap().data, no),
            }
        }
    }
}

struct Tree;

#[Object]
impl Tree {
    async fn me(&self) -> Tree {
        Tree
    }

    async fn a(&self) -> i32 {
        1
    }

    async fn b(&self) -> i32 {
        2
    }
}

/// What has nothing to skip is shared between the requests for a document, and with
/// it how it runs. That must not go for what spreads a fragment, in which another
/// request skips something else.
#[tokio::test]
async fn what_a_fragment_skips_is_up_to_each_request() {
    let schema = Schema::build(Tree, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let query = "query($on: Boolean!) { \
                     same: me { me { a } } \
                     spread: me { me { ...F } } \
                     inline: me { ... on Tree { me { a ...F } } } \
                     direct: me { me { a @skip(if: $on) b } } \
                 } \
                 fragment F on Tree { a me { b @include(if: $on) a } }";
    for on in [true, false, true, false] {
        let request = Request::new(query).variables(Variables::from_value(value!({ "on": on })));
        let data = schema.execute(request).await.into_result().unwrap().data;
        let (fragment, direct) = if on {
            (
                value!({ "a": 1, "me": { "b": 2, "a": 1 } }),
                value!({ "b": 2 }),
            )
        } else {
            (
                value!({ "a": 1, "me": { "a": 1 } }),
                value!({ "a": 1, "b": 2 }),
            )
        };
        assert_eq!(
            data,
            value!({
                "same": { "me": { "a": 1 } },
                "spread": { "me": (fragment.clone()) },
                "inline": { "me": (fragment) },
                "direct": { "me": (direct) },
            }),
            "{on}"
        );
    }
}

#[tokio::test]
async fn an_empty_selection_set_in_a_remembered_document() {
    let schema = Schema::build(Tree, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let query = "query($on: Boolean!) { me {} other: me { me {} a @include(if: $on) ...F } } \
                 fragment F on Tree { last: me @skip(if: $on) {} }";
    for _ in 0..2 {
        for (on, other) in [
            (true, value!({ "me": {}, "a": 1 })),
            (false, value!({ "me": {}, "last": {} })),
        ] {
            let request =
                Request::new(query).variables(Variables::from_value(value!({ "on": on })));
            let data = schema.execute(request).await.into_result().unwrap().data;
            assert_eq!(data, value!({ "me": {}, "other": (other) }), "{on}");
        }
        let errors = schema.execute("{ me { a {} } }").await.errors;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("must not have a selection"));
    }
}

/// Each name is looked up. With a search for each, this took minutes.
#[tokio::test]
async fn many_variables() {
    use std::fmt::Write;

    let schema = schema()
        .limit_document_items(usize::MAX)
        .limit_selections(usize::MAX)
        .limit_input_values(usize::MAX)
        .finish()
        .unwrap();
    let count = 100_000;
    let mut query = String::from("query(");
    for at in 0..count {
        write!(query, "$n{at}: Int = {at} $c{at}: Boolean = true ").unwrap();
    }
    query.push_str(") {");
    for at in 0..count {
        write!(query, "a{at}: double(n: $n{at}) @skip(if: $c{at}) ").unwrap();
    }
    for at in 0..count {
        write!(query, "b{at}: double(n: $n{at}) ").unwrap();
    }
    query.push('}');
    let data = schema.execute(query).await.into_result().unwrap().data;
    let data = data.to_string();
    assert!(data.contains("b700: 1400"));
    assert!(!data.contains("a700:"));
}
