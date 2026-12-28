// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is said about a value that does not fit, below each list and non-null of a type,
//! for one that is written in the query and for one that is sent.

#![cfg(feature = "resolvers")]

use std::cell::RefCell;

use graphql_turbo::*;
use serde_json::{Value as Json, json};

#[derive(InputObject)]
struct Tree {
    id: i32,
    kind: Option<Kind>,
    one: Option<Box<Tree>>,
    some: Option<Vec<Option<Tree>>>,
    all: Option<Vec<Tree>>,
    choice: Option<Choice>,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Kind {
    Oak,
}

#[derive(OneofObject)]
enum Choice {
    Id(i32),
    Trees(Vec<Tree>),
}

thread_local! {
    /// Where the stack was at each [`Mark`].
    static MARKS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct Mark;

#[Scalar]
impl ScalarType for Mark {
    fn parse(_: Value) -> InputValueResult<Self> {
        let here = 0_u8;
        let at = std::ptr::from_ref(std::hint::black_box(&here)).addr();
        MARKS.with_borrow_mut(|marks| marks.push(at));
        Ok(Mark)
    }

    fn to_value(&self) -> Value {
        Value::Null
    }
}

#[derive(InputObject)]
#[allow(dead_code)]
struct Level {
    mark: Mark,
    one: Option<Box<Level>>,
    all: Option<Vec<Level>>,
}

struct Query;

#[Object]
#[allow(unused_variables)]
impl Query {
    async fn may(&self, v: Option<i32>) -> i32 {
        1
    }

    async fn must(&self, v: i32) -> i32 {
        1
    }

    async fn list(&self, v: Option<Vec<Option<i32>>>) -> i32 {
        1
    }

    async fn list_of(&self, v: Option<Vec<i32>>) -> i32 {
        1
    }

    async fn must_list(&self, v: Vec<Option<i32>>) -> i32 {
        1
    }

    async fn must_list_of(&self, v: Vec<i32>) -> i32 {
        1
    }

    async fn lists(&self, v: Vec<Vec<i32>>) -> i32 {
        1
    }

    async fn some_lists(&self, v: Option<Vec<Option<Vec<Option<i32>>>>>) -> i32 {
        1
    }

    async fn text(&self, v: Vec<String>) -> i32 {
        1
    }

    async fn tree(&self, v: Tree) -> i32 {
        1
    }

    async fn level(&self, v: Level) -> i32 {
        1
    }

    async fn trees(&self, v: Vec<Tree>) -> i32 {
        1
    }
}

/// As it is written in a query. A text in capitals is the name of an enum value.
fn literal(value: &Json) -> String {
    match value {
        Json::Array(items) => {
            let items: Vec<_> = items.iter().map(literal).collect();
            format!("[{}]", items.join(", "))
        }
        Json::Object(fields) => {
            let field = |(name, value)| format!("{name}: {}", literal(value));
            let fields: Vec<_> = fields.iter().map(field).collect();
            format!("{{{}}}", fields.join(", "))
        }
        Json::String(text) if text.chars().all(|c| c.is_ascii_uppercase()) => text.clone(),
        value => value.to_string(),
    }
}

/// What is wrong with the value: nothing, or where it is and why.
type Fault = Option<(&'static str, &'static str)>;

#[tokio::test]
async fn the_error_of_a_value_below_each_wrapper() {
    let int = "expected type \"Int\"";
    let null_item = Some(("v.1", int));
    let cases: Vec<(&str, &str, Json, Fault)> = vec![
        ("may", "Int", json!(null), None),
        ("may", "Int", json!(1), None),
        ("may", "Int", json!("a"), Some(("v", int))),
        ("may", "Int", json!([1]), Some(("v", int))),
        ("must", "Int!", json!(1), None),
        ("must", "Int!", json!(null), Some(("v", int))),
        ("must", "Int!", json!(true), Some(("v", int))),
        ("list", "[Int]", json!(null), None),
        ("list", "[Int]", json!([1, null]), None),
        // One value is a list of one.
        ("list", "[Int]", json!(1), None),
        ("list", "[Int]", json!("a"), Some(("v", int))),
        ("list", "[Int]", json!([1, "a", "b"]), Some(("v.1", int))),
        ("listOf", "[Int!]", json!(null), None),
        ("listOf", "[Int!]", json!([1, null]), null_item),
        ("listOf", "[Int!]", json!([1, [2]]), null_item),
        ("mustList", "[Int]!", json!([null]), None),
        (
            "mustList",
            "[Int]!",
            json!(null),
            Some(("v", "expected type \"[Int]\"")),
        ),
        ("mustList", "[Int]!", json!([1, "a"]), null_item),
        (
            "mustListOf",
            "[Int!]!",
            json!(null),
            Some(("v", "expected type \"[Int!]\"")),
        ),
        ("mustListOf", "[Int!]!", json!([1, null]), null_item),
        ("mustListOf", "[Int!]!", json!([1, "a"]), null_item),
        ("mustListOf", "[Int!]!", json!("a"), Some(("v", int))),
        (
            "lists",
            "[[Int!]!]!",
            json!([[1], [2, null]]),
            Some(("v.1.1", int)),
        ),
        (
            "lists",
            "[[Int!]!]!",
            json!([[1], null]),
            Some(("v.1", "expected type \"[Int!]\"")),
        ),
        // Each of these stands for a list of one.
        ("lists", "[[Int!]!]!", json!([1, "a"]), Some(("v.1", int))),
        ("lists", "[[Int!]!]!", json!("a"), Some(("v", int))),
        ("someLists", "[[Int]]", json!([null, [null, 1]]), None),
        (
            "someLists",
            "[[Int]]",
            json!([null, [null, "a"]]),
            Some(("v.1.1", int)),
        ),
        (
            "text",
            "[String!]!",
            json!(["a", 1]),
            Some(("v.1", "expected type \"String\"")),
        ),
    ];
    for (field, ty, value, fault) in cases {
        check(field, ty, value, fault).await;
    }
}

#[tokio::test]
async fn the_error_of_a_value_in_an_object_below_each_wrapper() {
    let int = "expected type \"Int\"";
    let missing = "field \"id\" of type \"Int!\" is required but not provided";
    let no_kind = "enumeration type \"Kind\" does not contain the value \"ELM\"";
    let unknown = "unknown field \"other\" of type \"Tree\"";
    let one = "Oneof input objects requires have exactly one field";
    let not_null = "Oneof Input Objects require that exactly one field must be supplied and that field must not be null";
    let cases: Vec<(Json, Fault)> = vec![
        (
            json!({ "id": 1, "one": { "id": 2 }, "all": [{ "id": 3 }] }),
            None,
        ),
        (
            json!({ "id": 1, "kind": "OAK", "choice": { "id": 1 } }),
            None,
        ),
        (json!({}), Some(("", missing))),
        (json!(1), Some(("", "expected type \"Tree\""))),
        (json!({ "id": "a" }), Some((".id", int))),
        (json!({ "id": null }), Some((".id", int))),
        (json!({ "id": 1, "kind": "ELM" }), Some((".kind", no_kind))),
        (
            json!({ "id": 1, "kind": 1 }),
            Some((".kind", "expected type \"Kind\"")),
        ),
        (json!({ "id": 1, "other": 1 }), Some(("", unknown))),
        (json!({ "id": 1, "one": {} }), Some((".one", missing))),
        (
            json!({ "id": 1, "one": [] }),
            Some((".one", "expected type \"Tree\"")),
        ),
        (
            json!({ "id": 1, "one": { "id": 1, "one": { "id": "a" } } }),
            Some((".one.one.id", int)),
        ),
        (
            json!({ "id": 1, "some": [null, { "id": 1 }, {}] }),
            Some((".some.2", missing)),
        ),
        (
            json!({ "id": 1, "some": { "id": "a" } }),
            Some((".some.id", int)),
        ),
        (
            json!({ "id": 1, "all": [{ "id": 1 }, null] }),
            Some((".all.1", "expected type \"Tree\"")),
        ),
        (
            json!({ "id": 1, "all": [{ "id": 1, "all": [{ "id": 1 }, { "id": "a" }] }] }),
            Some((".all.0.all.1.id", int)),
        ),
        (json!({ "id": 1, "choice": {} }), Some((".choice", one))),
        (
            json!({ "id": 1, "choice": { "id": null } }),
            Some((".choice", not_null)),
        ),
        (
            json!({ "id": 1, "choice": { "trees": [{}] } }),
            Some((".choice.trees.0", missing)),
        ),
        // The first one that is wrong in the order of the value, and what is there before
        // what is missing or not known.
        (
            json!({ "all": [{}], "other": 1 }),
            Some((".all.0", missing)),
        ),
        (json!({ "other": 1 }), Some(("", missing))),
    ];
    for (value, fault) in cases {
        let at = |prefix: &str, value| {
            let fault = fault.map(|(path, message)| (format!("{prefix}{path}"), message));
            (value, fault)
        };
        let (tree, wrong) = at("v", value.clone());
        check("tree", "Tree!", tree, wrong).await;
        let (trees, wrong) = at("v.1", json!([{ "id": 0 }, value.clone()]));
        check("trees", "[Tree!]!", trees, wrong).await;
        // A single one stands for a list of one.
        let (tree, wrong) = at("v", value);
        check("trees", "[Tree!]!", tree, wrong).await;
    }
}

async fn check(field: &str, ty: &str, value: Json, fault: Option<(impl AsRef<str>, &str)>) {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let fault = fault.map(|(path, message)| format!("\"{}\", {message}", path.as_ref()));

    let written = format!("{{ {field}(v: {}) }}", literal(&value));
    let response = schema.execute(&written).await;
    let expected = fault.as_ref().map(|fault| {
        let pos = Pos {
            line: 1,
            column: field.len() as u32 + 4,
        };
        (format!("Invalid value for argument {fault}"), vec![pos])
    });
    assert_eq!(errors(&response), Vec::from_iter(expected), "{written}");

    let query = format!("query($v: {ty}) {{ {field}(v: $v) }}");
    // `Variables::from_json` is only there with the feature `serde_json`.
    let variables: Variables = serde_json::from_value(json!({ "v": &value })).unwrap();
    let response = schema
        .execute(Request::new(&query).variables(variables))
        .await;
    let message = |fault| match value {
        // This is an error of the variable itself.
        Json::Null => format!("Variable \"$v\" of the type \"{ty}\" must not be null."),
        _ => format!("Invalid value for variable {fault}"),
    };
    let expected = fault.map(|fault| (message(fault), vec![Pos { line: 1, column: 7 }]));
    assert_eq!(errors(&response), Vec::from_iter(expected), "{ty} {value}");
}

fn errors(response: &Response) -> Vec<(String, Vec<Pos>)> {
    let errors = response.errors.iter();
    let error = |err: &ServerError| (err.message.clone(), err.locations().to_vec());
    errors.map(error).collect()
}

/// How much of the stack the check takes for each level of a value, also without
/// optimizations. A list and what is in it are one level here.
#[tokio::test]
async fn a_level_of_a_value_takes_little_of_the_stack() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let (mut one, mut all) = (value!({ "mark": 1 }), value!({ "mark": 1 }));
    for _ in 0..9 {
        one = value!({ "mark": 1, "one": one });
        all = value!({ "mark": 1, "all": [all] });
    }
    let mut each = Vec::new();
    for value in [one, all] {
        MARKS.take();
        let variables = Variables::from_value(value!({ "v": value }));
        let request = Request::new("query($v: Level!) { level(v: $v) }").variables(variables);
        assert_eq!(schema.execute(request).await.errors, []);
        // The first ten are of the check of the variable.
        let marks = MARKS.take();
        each.push((marks[0] - marks[9]) / 9);
    }
    assert!(each[0] <= 900 && each[1] <= 1_228, "{each:?} bytes");
}
