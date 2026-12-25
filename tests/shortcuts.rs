// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Work that is left out where it makes no difference: requests whose answers are
//! those of the long way.

#![cfg(feature = "resolvers")]

use std::{
    pin::pin,
    task::{Context as TaskContext, Poll, Waker},
};

use futures_util::StreamExt;
use graphql_turbo::*;

#[derive(InputObject, Debug)]
struct Filter {
    n: Option<i64>,
    #[graphql(default = 7)]
    with_default: i64,
    list: Option<Vec<i64>>,
    inner: Option<Box<Filter>>,
}

struct Query;

#[Object]
impl Query {
    async fn number(&self, #[graphql(default = 5)] n: i64, m: Option<i64>) -> String {
        format!("{n} {m:?}")
    }

    async fn filter(&self, filter: Filter) -> String {
        format!("{filter:?}")
    }

    async fn flag(&self) -> bool {
        true
    }

    async fn me(&self) -> Query {
        Query
    }

    /// Whether another schema answers.
    async fn other(&self, ctx: &Context<'_>, query: String) -> Result<bool> {
        let schema = ctx.data::<Other>()?;
        Ok(schema.0.execute(query).await.is_ok())
    }

    async fn runs(&self, query: Runs) -> Vec<bool> {
        query.0
    }
}

type TestSchema = Schema<Query, EmptyMutation, EmptySubscription>;

struct Other(TestSchema);

fn build(
    width: IntWidth,
    mode: ValidationMode,
) -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .int_width(width)
        .validation_mode(mode)
}

const MODES: [ValidationMode; 2] = [ValidationMode::Strict, ValidationMode::Fast];
const WIDTHS: [IntWidth; 2] = [IntWidth::Bits32, IntWidth::Bits64];

/// A scalar that runs a query on schemas with the default rules when it is parsed.
struct Runs(Vec<bool>);

#[Scalar]
impl ScalarType for Runs {
    fn parse(value: Value) -> InputValueResult<Self> {
        let Value::String(query) = value else {
            return Err(InputValueError::expected_type(value));
        };
        let mut runs = Vec::new();
        for mode in MODES {
            let schema = build(IntWidth::Bits32, mode).finish().unwrap();
            let mut context = TaskContext::from_waker(Waker::noop());
            match pin!(schema.execute(query.as_str())).poll(&mut context) {
                Poll::Ready(response) => runs.push(response.is_ok()),
                Poll::Pending => panic!("nothing in it waits"),
            }
            match pin!(schema.execute_stream(query.as_str()).next()).poll(&mut context) {
                Poll::Ready(response) => runs.push(response.unwrap().is_ok()),
                Poll::Pending => panic!("nothing in it waits"),
            }
        }
        // The rules of the schema that this is a scalar of are as they were.
        runs.push(<i64 as InputType>::parse(Some(value!(3_000_000_000_i64))).is_ok());
        Ok(Self(runs))
    }

    fn to_value(&self) -> Value {
        Value::Null
    }
}

/// Picks numbers in an order that is the same each time.
struct Picks(u64);

impl Picks {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % end
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    fn selections(&mut self, depth: usize, length: usize, fragments: bool) -> String {
        let mut text = String::from("{ ");
        for at in 0..length {
            let name = match self.below(12) {
                0 => "x".to_owned(),
                1 => "y".to_owned(),
                _ => format!("k{at}"),
            };
            let on = self.of(&["", "", "", "@skip(if: true)", "@include(if: $on)"]);
            let length = 1 + self.below(4);
            text += &match self.below(if depth > 0 { 7 } else { 4 }) {
                0 => format!("{name}: number(n: {}) {on} ", self.below(2)),
                1 => format!("{name}: number {on} "),
                2 => format!("{name}: flag {on} "),
                3 if fragments => format!("...F {on} "),
                3 => format!("{name}: __typename {on} "),
                4 if fragments => {
                    let inner = self.selections(depth - 1, length, true);
                    format!("... on Query {on} {inner} ")
                }
                _ => {
                    let inner = self.selections(depth - 1, length, fragments);
                    format!("{name}: me {on} {inner} ")
                }
            };
        }
        text + "}"
    }
}

/// Fields are not compared if no two of them can meet. An operation beside them in
/// which some can makes all of them be compared.
#[tokio::test]
async fn fields_that_are_not_compared_have_no_conflicts() {
    let schema = build(IntWidth::Bits32, ValidationMode::Strict)
        .finish()
        .unwrap();
    let mut picks = Picks(1_234_567_890_123);
    let mut valid = 0;
    for _ in 0..1500 {
        let length = picks.of(&[1, 3, 5, 23, 24, 25, 26]);
        let fragments = picks.below(3) == 0;
        let mut query = format!(
            "query A($on: Boolean = true) {{ flag @skip(if: $on) me {} }} ",
            picks.selections(3, length, fragments)
        );
        if fragments {
            let fragment = picks.selections(0, 3, false).replace("$on", "true");
            query += &format!("fragment F on Query {fragment} query B {{ ...F }} ");
        }
        let run = |query: String| schema.execute(Request::new(query).operation_name("A"));
        let compared = run(format!("{query} query C {{ ... {{ flag }} }}")).await;
        let response = run(query.clone()).await;
        assert_eq!(response.errors, compared.errors, "{query}");
        valid += usize::from(response.is_ok());
    }
    assert!((300..1200).contains(&valid), "{valid}");
}

/// Two schemas are asked in turns, on one thread, and answer like new ones.
#[tokio::test]
async fn a_known_document_answers_like_a_new_one() {
    let queries = [
        "query A($n: Int = 3, $on: Boolean = true) { number(n: $n) me { ...F } } \
         query B($n: Int!, $on: Boolean!) { me { number(m: $n) @skip(if: $on) } ...F } \
         fragment F on Query { x: number(n: $n, m: $n) y: me @include(if: $on) { number } }",
        "query A($f: Filter!) { filter(filter: $f) }",
        "query A($n: Int, $on: Boolean = false) { \
           filter(filter: { n: $n, list: [1, 2], inner: { n: 2147483648 } }) \
           me { number @skip(if: $on) } }",
        "query A($n: Int = 2147483648) { number(n: $n) }",
        "query A($n: Int) { number(n: 1, m: $n) b: number(n: 1, m: $n) }",
        "query A($n: [Int!]) { filter(filter: { list: $n }) }",
        "query A($n: Int) { filter(filter: { n: $n }) } \
         query B($n: Int) { filter(filter: { withDefault: $n }) }",
        "{ number(n: 3000000000) }",
    ];
    let numbers = [
        "",
        "1",
        "null",
        "3000000000",
        "-0",
        "1.5",
        "\"a\"",
        "[1, null]",
        "[3000000000]",
        "9007199254740993",
        "18446744073709551615",
    ];
    let filters = [
        "",
        r#"{ "n": 1 }"#,
        r#"{ "n": 3000000000 }"#,
        r#"{ "withDefault": null }"#,
        r#"{ "list": 4, "inner": { "withDefault": 3000000000 } }"#,
        r#"{ "other": 1 }"#,
        "null",
        r#"{ "inner": { "inner": { "n": 1.5 } } }"#,
    ];
    let mut picks = Picks(88_172_645_463_325_252);
    let mut valid = 0;
    for mode in MODES {
        let known = WIDTHS.map(|width| build(width, mode).finish().unwrap());
        for _ in 0..1000 {
            let at = picks.below(2);
            let query = picks.of(&queries);
            let mut variables = Vec::new();
            for (name, value) in [
                ("n", picks.of(&numbers)),
                ("f", picks.of(&filters)),
                ("on", picks.of(&["", "true", "false", "null"])),
            ] {
                if !value.is_empty() {
                    variables.push(format!("\"{name}\": {value}"));
                }
            }
            let variables = format!("{{ {} }}", variables.join(", "));
            let name = picks.of(&[None, Some("A"), Some("B"), Some("C")]);
            let request = || {
                let variables: Variables = serde_json::from_str(&variables).unwrap();
                let request = Request::new(query).variables(variables);
                match name {
                    Some(name) => request.operation_name(name),
                    None => request,
                }
            };
            let new = build(WIDTHS[at], mode).finish().unwrap();
            let response = known[at].execute(request()).await;
            let expected = new.execute(request()).await;
            let place = format!("{query} {variables} {name:?} {:?}", WIDTHS[at]);
            assert_eq!(response.errors, expected.errors, "{place}");
            let data = response.data.to_string();
            assert_eq!(data, expected.data.to_string(), "{place}");
            assert!(at == 1 || !data.contains("3000000000"), "{place}: {data}");
            valid += usize::from(response.is_ok());
        }
    }
    assert!(valid > 200, "{valid}");
}

#[tokio::test]
async fn a_schema_in_a_resolver_of_another_has_its_own_rules() {
    let query = r#"{ other(query: "{ number(n: 3000000000) }") }"#;
    for mode in MODES {
        for [outer, inner] in [WIDTHS, [WIDTHS[1], WIDTHS[0]]] {
            let other = build(inner, mode).finish().unwrap();
            let schema = build(outer, mode).data(Other(other)).finish().unwrap();
            // An error half way leaves nothing behind.
            let wrong = "{ filter(filter: { n: 3000000000, list: [1, 1.5] }) }";
            assert!(schema.execute(wrong).await.is_err());
            assert_eq!(
                schema.execute(query).await.into_result().unwrap().data,
                value!({ "other": inner == IntWidth::Bits64 }),
                "{mode:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_schema_in_a_scalar_of_another_has_its_own_rules() {
    for width in WIDTHS {
        let schema = build(width, ValidationMode::Strict).finish().unwrap();
        let response = schema
            .execute(r#"{ runs(query: "{ number(n: 3000000000) }") }"#)
            .await;
        assert_eq!(
            response.into_result().unwrap().data,
            value!({ "runs": [false, false, false, false, width == IntWidth::Bits64] }),
            "{width:?}"
        );
    }
}
