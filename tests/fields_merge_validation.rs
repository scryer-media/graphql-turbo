// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Validation of selections that overlap.
//! https://spec.graphql.org/September2025/#sec-Field-Selection-Merging

#![cfg(feature = "resolvers")]

use std::time::{Duration, Instant};

use graphql_turbo::*;

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Color {
    Red,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Dog {
    size: i32,
    tags: Vec<String>,
}

#[ComplexObject]
impl Dog {
    async fn name(&self) -> String {
        "a".to_string()
    }

    async fn color(&self) -> Color {
        Color::Red
    }

    async fn knows(&self, command: i32, times: Option<i32>) -> bool {
        command == 1 && times.is_none()
    }

    async fn friend(&self) -> Option<Box<Pet>> {
        None
    }

    async fn house(&self) -> House {
        House { rooms: 1 }
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Cat {
    size: Option<i32>,
    tags: String,
}

#[ComplexObject]
impl Cat {
    async fn name(&self) -> String {
        "a".to_string()
    }

    async fn color(&self) -> String {
        "red".to_string()
    }

    async fn knows(&self, command: i32, times: Option<i32>) -> bool {
        command == 2 && times.is_none()
    }

    async fn friend(&self) -> Option<Box<Pet>> {
        None
    }

    async fn house(&self) -> Basket {
        Basket {
            rooms: "one".to_string(),
            soft: true,
        }
    }
}

#[derive(SimpleObject)]
struct House {
    rooms: i32,
}

#[derive(SimpleObject)]
struct Basket {
    rooms: String,
    soft: bool,
}

#[derive(Interface)]
#[graphql(field(name = "name", ty = "String"))]
enum Pet {
    Dog(Dog),
    Cat(Cat),
}

fn dog() -> Dog {
    Dog {
        size: 1,
        tags: vec![],
    }
}

struct Query;

#[Object]
impl Query {
    async fn dog(&self) -> Dog {
        dog()
    }

    async fn pet(&self) -> Pet {
        Pet::Dog(dog())
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_recursive_depth(1000)
        .limit_selections(usize::MAX)
        .finish()
        .unwrap()
}

async fn errors(query: &str) -> Vec<String> {
    schema()
        .execute(query)
        .await
        .errors
        .into_iter()
        .map(|err| err.message)
        .collect()
}

#[track_caller]
fn assert_conflict(errors: Vec<String>, name: &str, reason: &str) {
    assert_eq!(
        errors,
        [format!(
            "Fields \"{name}\" conflict because {reason}. Use different aliases on the fields to \
             fetch both if this was intentional."
        )]
    );
}

#[tokio::test]
async fn fields_that_merge() {
    for query in [
        "{ dog { name name } }",
        "{ dog { n: name n: name } }",
        "{ dog { knows(command: 1, times: 2) knows(times: 2, command: 1) } }",
        "{ dog { ...A ...A name } } fragment A on Dog { name ... on Dog { name } }",
        // The name of a type is the same field in each.
        "{ pet { __typename ... on Dog { __typename } } }",
        // One object is never both.
        "{ pet { ... on Dog { knows(command: 1) } ... on Cat { knows(command: 2) } } }",
        "{ pet { ... on Dog { x: name } ... on Cat { x: tags } } }",
        "{ pet { ... on Dog { house { rooms } } ... on Cat { house { soft } } } }",
        // Nor are its fields.
        "{ pet { ... on Dog { friend { x: name } }
                 ... on Cat { friend { ... on Cat { x: tags } } } } }",
    ] {
        assert_eq!(errors(query).await, [""; 0], "{query}");
    }
}

#[tokio::test]
async fn different_fields() {
    let reason = "\"name\" and \"tags\" are different fields";
    for query in [
        "{ pet { ... on Cat { x: name x: tags } } }",
        "{ dog { x: name ... on Dog { x: tags } } }",
        "{ dog { x: name ... { x: tags } } }",
        "{ pet { x: name ... on Cat { x: tags } } }",
        "{ pet { ... on Pet { x: name } ... on Cat { x: tags } } }",
        "{ pet { ...A ...B } } fragment A on Pet { x: name } fragment B on Cat { x: tags }",
        // In the selections of two fields that are merged.
        "{ pet { ... on Cat { friend { x: name } friend { ... on Cat { x: tags } } } } }",
        "{ pet { ...A } pet { ...B } } fragment A on Pet { x: name } fragment B on Cat { x: tags }",
        "{ dog { ...A friend { x: name } } }
         fragment A on Dog { ...B } fragment B on Dog { friend { ...C } }
         fragment C on Cat { x: tags }",
        // Met first where there is no conflict.
        "{ a: dog { ...A } b: dog { ...B } c: dog { ...A ...B } }
         fragment A on Dog { x: name } fragment B on Dog { x: tags }",
    ] {
        assert_conflict(errors(query).await, "x", reason);
    }
}

#[tokio::test]
async fn different_arguments() {
    for query in [
        "{ dog { knows(command: 1) knows(command: 2) } }",
        "{ dog { knows(command: 1) knows(command: 1, times: 1) } }",
        "{ dog { knows(command: 1, times: 1) knows(command: 1) } }",
        "{ dog { ... { knows(command: 1) } ... on Dog { knows(command: 2) } } }",
        "{ dog { knows(command: 1) } dog { knows(command: 2) } }",
        "query($a: Int! = 1) { dog { knows(command: 1) knows(command: $a) } }",
    ] {
        assert_conflict(
            errors(query).await,
            "knows",
            "they have differing arguments",
        );
    }
}

/// A response has one shape, also where one object cannot have both fields.
#[tokio::test]
async fn different_shapes() {
    for (a, b, types) in [
        ("size", "size", "\"Int!\" and \"Int\""),
        ("tags", "tags", "\"[String!]!\" and \"String!\""),
        ("color", "color", "\"Color!\" and \"String!\""),
        ("name", "house { soft }", "\"String!\" and \"Basket!\""),
    ] {
        let query = format!("{{ pet {{ ... on Dog {{ x: {a} }} ... on Cat {{ x: {b} }} }} }}");
        assert_conflict(
            errors(&query).await,
            "x",
            &format!("they return conflicting types {types}"),
        );
    }

    let reason = "they return conflicting types \"Int!\" and \"String!\"";
    for query in [
        "{ pet { ... on Dog { house { rooms } } ... on Cat { house { rooms } } } }",
        "{ pet { ...D ...C } }
         fragment D on Dog { house { rooms } } fragment C on Cat { house { ...B } }
         fragment B on Basket { rooms }",
    ] {
        assert_conflict(errors(query).await, "rooms", reason);
    }
}

async fn assert_quick(query: String) -> Vec<String> {
    let start = Instant::now();
    let errors = errors(&query).await;
    // A bound for failure only. These take seconds to ages if each pair of fields,
    // or each path to a fragment, is looked at.
    assert!(start.elapsed() < Duration::from_secs(20));
    errors
}

#[tokio::test]
async fn many_equal_fields() {
    let query = format!("{{ dog {{ {} }} }}", "name ".repeat(50_000));
    assert_eq!(assert_quick(query).await, [""; 0]);
    let query = format!("{{ {} }}", "dog { house { rooms } } ".repeat(20_000));
    assert_eq!(assert_quick(query).await, [""; 0]);
}

/// Each fragment spreads the next one twice.
#[tokio::test]
async fn many_paths_to_a_fragment() {
    let mut query = "{ dog { friend { ...F0 } } }".to_string();
    for i in 0..60 {
        let next = i + 1;
        query += &format!(
            " fragment F{i} on Dog {{ friend {{ ...F{next} }} b: friend {{ name ...F{next} }} }}"
        );
    }
    query += " fragment F60 on Dog { name }";
    assert_eq!(assert_quick(query).await, [""; 0]);
}

/// The sets of selections that are merged with each other double at each level.
#[tokio::test]
async fn many_sets_of_fields() {
    fn check(err: &ServerError, limit: usize) {
        assert_eq!(
            err.message,
            "Too many combinations of fields that are merged with each other."
        );
        assert_eq!(err.code, Some(ErrorCode::TooManyFieldComparisons));
        assert_eq!(
            serde_json::to_value(err).unwrap()["extensions"],
            serde_json::json!({"code": "TOO_MANY_FIELD_COMPARISONS", "limit": limit})
        );
    }

    const DEPTH: usize = 40;
    let mut query = "{ dog { ...S0 } }".to_string();
    for i in 0..DEPTH {
        let next = i + 1;
        query += &format!(
            " fragment S{i} on Dog {{ a: friend {{ ...S{next} ...N0x{next} }} b: friend {{ ...S{next} }} }}"
        );
        for k in 0..i {
            query += &format!(
                " fragment N{k}x{i} on Dog {{ a: friend {{ ...N{0}x{next} }} b: friend {{ ...N{0}x{next} }} }}",
                k + 1
            );
        }
    }
    query += &format!(" fragment S{DEPTH} on Dog {{ name }}");
    for k in 0..DEPTH {
        query += &format!(" fragment N{k}x{DEPTH} on Dog {{ name }}");
    }
    let build = || {
        Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_recursive_depth(100)
            .limit_selections(usize::MAX)
    };
    let schema = build().finish().unwrap();
    let response = schema.execute(&*query).await;
    assert_eq!(response.errors.len(), 1);
    check(&response.errors[0], 1_000_000);

    let schema = build().limit_field_comparisons(20).finish().unwrap();
    // No fields can meet here, so nothing is compared.
    let query = (0..20).map(|k| format!("a{k}: name ")).collect::<String>();
    let response = schema.execute(format!("{{ dog {{ {query} }} }}")).await;
    assert_eq!(response.errors, []);
    assert_eq!(schema.execute("{ dog { name } }").await.errors, []);
    let response = schema
        .execute("{ dog { name size tags color } }".replace("tags", &"name ".repeat(20)))
        .await;
    assert_eq!(response.errors.len(), 1);
    check(&response.errors[0], 20);
}

/// A list of fields with names of their own is not compared, up to some length.
#[tokio::test]
async fn a_name_that_is_there_twice_is_found_in_a_list_of_any_length() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for length in [2, 3, 23, 24, 25, 26, 100] {
        let names = |last: &str| {
            let mut names: Vec<_> = (1..length).map(|k| format!("a{k}: name")).collect();
            names.push(last.to_owned());
            format!("{{ dog {{ {} }} }}", names.join(" "))
        };
        let response = schema.execute(names("size")).await;
        assert_eq!(response.errors, [], "{length}");
        let response = schema.execute(names("a1: name")).await;
        assert_eq!(response.errors, [], "{length}");
        let response = schema.execute(names("a1: size")).await;
        assert_eq!(response.errors.len(), 1, "{length}");
        let response = schema.execute(names("... { a1: size }")).await;
        assert_eq!(response.errors.len(), 1, "{length}");
    }
}
