// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The value of a scalar that is written in a document, with variables in it, is
//! checked before anything is executed: with the variables as the operation that runs
//! has them, and only where that one leads to.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::*;

/// An object that says of a value whether it is refused.
struct Even;

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        if value == value!({ "n": 1 }) {
            return Err("odd".into());
        }
        if value == value!({}) {
            return Err("empty".into());
        }
        if value == value!({ "n": [null] }) {
            return Err("null".into());
        }
        Ok(Self)
    }

    fn to_value(&self) -> Value {
        Value::Null
    }
}

struct Query;

#[Object]
impl Query {
    async fn n(&self, n: i32) -> i32 {
        n
    }

    async fn even(&self, #[graphql(name = "even")] _even: Even) -> bool {
        true
    }
}

struct Mutation(Arc<AtomicUsize>);

#[Object]
impl Mutation {
    async fn commit(&self) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed);
        true
    }

    async fn even(&self, #[graphql(name = "even")] _even: Even) -> bool {
        true
    }
}

type Tested = (Schema<Query, Mutation, EmptySubscription>, Arc<AtomicUsize>);

/// With a cache for documents, so that the second request with one is a warm one.
fn schema() -> Tested {
    let calls = Arc::new(AtomicUsize::new(0));
    let schema = Schema::build(Query, Mutation(calls.clone()), EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    (schema, calls)
}

/// The data, or the errors with where they are. No error is one of a field.
async fn run(
    schema: &Schema<Query, Mutation, EmptySubscription>,
    query: &str,
    operation: Option<&str>,
    variables: Value,
) -> Result<Value, Vec<String>> {
    let mut request = Request::new(query).variables(Variables::from_value(variables));
    if let Some(operation) = operation {
        request = request.operation_name(operation);
    }
    let response = schema.execute(request).await;
    if response.errors.is_empty() {
        return Ok(response.data.into_tree().unwrap());
    }
    assert!(response.is_request_error(), "{:?}", response.errors);
    let errors = response.errors.iter().map(|err| {
        let at = err.locations()[0];
        format!("{}:{} {}", at.line, at.column, err.message)
    });
    Err(errors.collect())
}

fn invalid(at: &str, reason: &str) -> Result<Value, Vec<String>> {
    Err(vec![format!(
        "{at} Invalid value for argument \"even\", expected type \"Even\": {reason}"
    )])
}

#[tokio::test]
async fn a_default_is_checked_before_a_mutation_runs() {
    let query = "mutation($n: Int! = 1) { commit even(even: { n: $n }) }";
    let (schema, calls) = schema();
    let done = value!({ "commit": true, "even": true });
    // Valid first, so that the cache has the document, and then each twice.
    for (variables, expected, count) in [
        (value!({ "n": 1 }), invalid("1:38", "odd"), 0),
        (value!({}), invalid("1:38", "odd"), 0),
        (value!({ "n": 2 }), Ok(done.clone()), 1),
        (value!({}), invalid("1:38", "odd"), 1),
        (value!({ "n": 1 }), invalid("1:38", "odd"), 1),
        (value!({ "n": 2 }), Ok(done), 2),
        (value!({}), invalid("1:38", "odd"), 2),
    ] {
        let answer = run(&schema, query, None, variables.clone()).await;
        assert_eq!(answer, expected, "{variables}");
        assert_eq!(calls.load(Ordering::Relaxed), count, "{variables}");
    }
}

#[tokio::test]
async fn a_variable_that_is_left_out_is_so_in_the_check() {
    let (schema, calls) = schema();
    let field = "mutation($n: Int) { commit even(even: { n: $n }) }";
    let item = "mutation($n: Int) { commit even(even: { n: [$n] }) }";
    for _ in 0..2 {
        let answer = run(&schema, field, None, value!({})).await;
        assert_eq!(answer, invalid("1:33", "empty"));
        let answer = run(&schema, item, None, value!({})).await;
        assert_eq!(answer, invalid("1:33", "null"));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for query in [field, item] {
        let answer = run(&schema, query, None, value!({ "n": 2 })).await;
        assert_eq!(answer, Ok(value!({ "commit": true, "even": true })));
        assert!(run(&schema, query, None, value!({})).await.is_err());
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn a_variable_that_is_not_defined_is_only_that() {
    let (schema, calls) = schema();
    for query in [
        "mutation { commit even(even: { n: $n }) }",
        "mutation Q { commit even(even: { n: $n }) }",
    ] {
        for variables in [value!({}), value!({ "n": 1 })] {
            let errors = run(&schema, query, None, variables).await.unwrap_err();
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(
                errors[0].contains("Variable \"$n\" is not defined"),
                "{errors:?}"
            );
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn an_operation_does_not_have_its_variables_in_fragments_of_another() {
    let (schema, _) = schema();
    for query in [
        "query A($n: Int!) { n(n: $n) } query B($n: Int!) { ...F } \
         fragment F on Query { even(even: { n: $n }) }",
        "query A($n: Int!) { n(n: $n) } query B($n: Int!) { ... { ...G } } \
         fragment G on Query { ...F } fragment F on Query { even(even: { n: $n }) }",
        "query A($n: Int!) { n(n: $n) } query B($n: Int!) { even(even: { n: $n }) }",
    ] {
        let at = format!("1:{}", query.find("even: {").unwrap() + 1);
        for n in [1, 2, 1] {
            let answer = run(&schema, query, Some("A"), value!({ "n": n })).await;
            assert_eq!(answer, Ok(value!({ "n": n })), "{query}");
            let answer = run(&schema, query, Some("B"), value!({ "n": n })).await;
            let expected = match n {
                1 => invalid(&at, "odd"),
                _ => Ok(value!({ "even": true })),
            };
            assert_eq!(answer, expected, "{query}");
        }
    }
}

#[tokio::test]
async fn a_fragment_of_two_operations_has_the_variables_of_the_one_that_runs() {
    let query = "query A($n: Int! = 1) { ...F } query B($n: Int! = 2) { ...F } \
                 fragment F on Query { even(even: { n: $n }) }";
    let at = format!("1:{}", query.find("even: {").unwrap() + 1);
    let (schema, _) = schema();
    let even = || Ok(value!({ "even": true }));
    for _ in 0..2 {
        for (operation, variables, expected) in [
            ("A", value!({}), invalid(&at, "odd")),
            ("B", value!({}), even()),
            ("A", value!({ "n": 2 }), even()),
            ("B", value!({ "n": 1 }), invalid(&at, "odd")),
        ] {
            let answer = run(&schema, query, Some(operation), variables.clone()).await;
            assert_eq!(answer, expected, "{operation} {variables}");
        }
    }
}

/// What does not depend on a variable is checked in all of the document.
#[tokio::test]
async fn a_literal_is_checked_in_the_fragments_of_others() {
    let query = "query A { n(n: 2) } query B { ...F } fragment F on Query { even(even: { n: 1 }) }";
    let (schema, _) = schema();
    for _ in 0..2 {
        let answer = run(&schema, query, Some("A"), value!({})).await;
        assert_eq!(answer, invalid("1:65", "odd"));
    }
}
