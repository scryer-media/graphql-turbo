// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `limit_input_values` is for the values that resolvers hold at once. What one was given is
//! there for the others again once it is done.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::FutureExt;
use graphql_turbo::*;

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;

/// How many resolvers with an argument were called.
#[derive(Clone, Default)]
struct Calls(Arc<AtomicUsize>);

impl Calls {
    fn add(ctx: &Context<'_>) {
        ctx.data_unchecked::<Self>()
            .0
            .fetch_add(1, Ordering::Relaxed);
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// Each has a hundred numbers, although nothing is written of them.
#[derive(InputObject)]
struct Large {
    #[graphql(default_with = "[0; 100].to_vec()")]
    numbers: Vec<i32>,
}

struct Node;

#[Object]
impl Node {
    async fn large(&self, of: Vec<Large>) -> usize {
        of.iter().map(|it| it.numbers.len()).sum()
    }

    async fn plus(&self, by: i32) -> i32 {
        by
    }

    async fn nodes(&self, n: usize) -> Vec<Self> {
        (0..n).map(|_| Self).collect()
    }

    async fn sum(&self, ctx: &Context<'_>, of: Vec<i32>) -> i32 {
        Calls::add(ctx);
        of.iter().sum()
    }

    /// Holds them until all others that may be called were.
    async fn sum_later(&self, ctx: &Context<'_>, of: Vec<i32>) -> i32 {
        Calls::add(ctx);
        tokio::task::yield_now().await;
        of.iter().sum()
    }
}

#[derive(Clone, SimpleObject)]
#[graphql(complex)]
struct Row {
    id: i32,
}

#[ComplexObject]
impl Row {
    #[graphql(batch)]
    async fn together(rows: &[&Self], of: Vec<i32>) -> Vec<Vec<Self>> {
        tokio::task::yield_now().await;
        let row = |row: &&Self| vec![Self { id: row.id }; usize::from(of.len() > 1)];
        rows.iter().map(row).collect()
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self, n: i32) -> Vec<Row> {
        (0..n).map(|id| Row { id }).collect()
    }

    async fn nodes(&self, n: usize) -> Vec<Node> {
        (0..n).map(|_| Node).collect()
    }
}

type Builder = SchemaBuilder<Query, EmptyMutation, EmptySubscription>;

fn build() -> Builder {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

fn code(response: &Response) -> Option<ErrorCode> {
    response.errors.first().and_then(|err| err.code)
}

#[test]
fn many_rows_with_many_arguments_are_answered() {
    let fields = (0..25).map(|at| format!("a{at}: plus(by: {at}) "));
    let query = format!("{{ nodes(n: 10000) {{ {} }} }}", fields.collect::<String>());
    // 250,000 arguments, and one at a time.
    let schema = build().finish().unwrap();
    let response = schema.execute(query).now_or_never().unwrap();
    assert_eq!(response.errors, []);
}

#[test]
fn lists_in_lists_with_an_argument_each_are_answered() {
    const LEVELS: usize = 29;
    let query = format!(
        "{{ nodes(n: 10000) {{ {} __typename {} }} }}",
        "nodes(n: 1) { ".repeat(LEVELS),
        "} ".repeat(LEVELS)
    );
    let schema = build().finish().unwrap();
    let response = schema.execute(query).now_or_never().unwrap();
    assert_eq!(response.errors, []);
}

const NUMBERS: usize = 10_000;

fn numbers(field: &str) -> (Request, Calls) {
    let calls = Calls::default();
    let query = format!("query($of: [Int!]!) {{ nodes(n: 1000) {{ {field}(of: $of) }} }}");
    let variables = Variables::from_value(value!({ "of": (vec![1; NUMBERS]) }));
    let request = Request::new(query).variables(variables).data(calls.clone());
    (request, calls)
}

/// 1,000 lists of 40 KB, of which one is there at a time.
#[test]
fn a_large_argument_of_many_rows_takes_the_memory_of_one() {
    let schema = build().finish().unwrap();
    let (request, calls) = numbers("sum");
    let start = counting::Start::now();
    let response = schema.execute(request).now_or_never().unwrap();
    let cost = start.cost();
    assert_eq!(response.errors, []);
    assert_eq!(calls.count(), 1_000);
    assert!(cost.bytes >= 1_000 * 4 * NUMBERS as u64, "{cost:?}");
    assert!(cost.peak <= 1 << 20, "{cost:?}");
}

/// If they are held at once there are as many as the limit has room for, and no resolver is
/// called for those that are refused.
#[tokio::test]
async fn resolvers_that_wait_hold_no_more_than_the_limit() {
    const LIMIT: usize = 100_000;
    let schema = build().limit_input_values(LIMIT).finish().unwrap();
    let (request, calls) = numbers("sumLater");
    let own = request.query.len() + NUMBERS + 1;
    let start = counting::Start::now();
    let response = schema.execute(request).await;
    let cost = start.cost();
    assert_eq!(code(&response), Some(ErrorCode::TooManyInputValues));
    assert_eq!(calls.count(), (LIMIT + own) / (NUMBERS + 1));
    // Each value of the limit stands for 64 bytes at most.
    assert!(cost.peak <= (64 * (LIMIT + own)) as i64, "{cost:?}");
}

const LOW: usize = 10;

const TWO_LISTS: &str = "query($of: [Int!]!) { nodes(n: 2) { sumLater(of: $of) } }";

/// The resolvers hold two lists at once, each of so many values with the list itself.
async fn hold_two(
    schema: &Schema<Query, EmptyMutation, EmptySubscription>,
    request: Request,
    values: usize,
) -> Option<ErrorCode> {
    let variables = Variables::from_value(value!({ "of": (vec![1; values - 1]) }));
    let request = request.variables(variables).data(Calls::default());
    code(&schema.execute(request).await)
}

/// Beyond the limit a request may hold a value for each byte of its query, and its variables
/// once. So one of the two lists is not of the limit.
#[tokio::test]
async fn what_a_request_brings_comes_on_top_of_the_limit() {
    let schema = build().limit_input_values(LOW).finish().unwrap();
    let most = LOW + TWO_LISTS.len();
    let refused = Some(ErrorCode::TooManyInputValues);
    for (values, code) in [(most, None), (most + 1, refused)] {
        let request = Request::new(TWO_LISTS);
        assert_eq!(hold_two(&schema, request, values).await, code, "{values}");
    }
}

/// A resolver that does not wait gives its values back before the next one is called.
#[tokio::test]
async fn resolvers_that_do_not_wait_have_the_same_room_in_turn() {
    let schema = build().limit_input_values(LOW).finish().unwrap();
    let refused = Some(ErrorCode::TooManyInputValues);
    for (field, code) in [("sum", None), ("sumLater", refused)] {
        let query = format!(
            "query($of: [Int!]!) {{ nodes(n: 1) {{ a: {field}(of: $of) b: {field}(of: $of) }} }}"
        );
        assert_eq!(
            hold_two(&schema, Request::new(query), 101).await,
            code,
            "{field}"
        );
    }
}

/// The query says nothing of the defaults that are filled in.
#[tokio::test]
async fn what_is_not_written_in_the_query_is_of_the_limit() {
    let query = "{ nodes(n: 1) { large(of: [{} {} {} {}]) } }";
    let refused = Some(ErrorCode::TooManyInputValues);
    for (limit, expected) in [(LOW, refused), (1_000, None)] {
        let schema = build().limit_input_values(limit).finish().unwrap();
        assert_eq!(code(&schema.execute(query).await), expected, "{limit}");
    }
}

/// It brings no query then, although the server has it.
#[cfg(feature = "persisted-queries")]
#[tokio::test]
async fn a_request_with_a_hash_brings_its_variables_only() {
    use graphql_turbo::persisted_queries::{PersistedQueries, QueryHash};

    let schema = build()
        .persisted_queries(PersistedQueries::Automatic { store: None })
        .limit_input_values(LOW)
        .finish()
        .unwrap();
    let refused = Some(ErrorCode::TooManyInputValues);
    let hash = QueryHash::of(TWO_LISTS).to_string();
    // The server has it from the first one.
    for (query, values, code) in [
        (TWO_LISTS, LOW, None),
        ("", LOW, None),
        ("", LOW + 1, refused),
        (TWO_LISTS, LOW + 1, None),
    ] {
        let mut request = Request::new(query);
        let persisted = value!({ "version": 1, "sha256Hash": (hash.clone()) });
        request
            .extensions
            .insert("persistedQuery".to_owned(), persisted);
        assert_eq!(
            hold_two(&schema, request, values).await,
            code,
            "{query} {values}"
        );
    }
}

/// What one part of a request held is there for the next one.
#[tokio::test]
async fn what_waited_is_given_back() {
    let schema = build().limit_input_values(1_000).finish().unwrap();
    // Each list has room for 100 resolvers that hold 10 values. The levels follow each other.
    let level = "sumLater(of: [1, 1, 1, 1, 1, 1, 1, 1, 1]) ";
    let query = |rows: usize| {
        let again =
            format!("nodes(n: 1) {{ {level} }}").replace("nodes(n: 1)", "again: nodes(n: 1)");
        format!("{{ nodes(n: {rows}) {{ {level} {again} }} }}")
    };
    let run = async |rows| {
        let request = Request::new(query(rows)).data(Calls::default());
        schema.execute(request).await
    };
    assert_eq!(run(50).await.errors, []);
    assert_eq!(code(&run(200).await), Some(ErrorCode::TooManyInputValues));
    // Nothing is left of that for another request.
    assert_eq!(run(50).await.errors, []);
}

/// The report has the most that there were at once.
#[test]
fn the_report_says_how_many_there_were_at_once() {
    let schema = build()
        .extension(extensions::LimitReport::always())
        .finish()
        .unwrap();
    let used = |rows: usize| {
        let query = format!(
            "{{ nodes(n: {rows}) {{ sum(of: [{}]) }} }}",
            "1 ".repeat(100)
        );
        let request = Request::new(query).data(Calls::default());
        let response = schema.execute(request).now_or_never().unwrap();
        assert_eq!(response.errors, []);
        response.extensions["limits"].clone()
    };
    let numbers = |report: Value| {
        let Value::Object(report) = report else {
            panic!("no report");
        };
        let Value::Object(used) = &report["used"] else {
            panic!("no numbers");
        };
        used["INPUT_VALUES"].clone()
    };
    // All of them are in the request.
    assert_eq!(numbers(used(1)), value!({ "used": 0, "limit": 250_000 }));
    assert_eq!(
        numbers(used(1_000)),
        value!({ "used": 0, "limit": 250_000 })
    );
}

/// A resolver for all rows holds its arguments once, and until it is done.
#[tokio::test]
async fn a_resolver_for_many_objects_gives_back_what_it_held() {
    let nested = "together(of: $of) { together(of: $of) { id } }";
    // The request has room for the one list that it has, and 50 more.
    let run = async |rows: usize, fields: &str| {
        let query = format!("query($of: [Int!]!) {{ rows(n: {rows}) {{ {fields} }} }}");
        let variables = Variables::from_value(value!({ "of": (vec![1; 1_000]) }));
        let schema = build().limit_input_values(50).finish().unwrap();
        schema
            .execute(Request::new(query).variables(variables))
            .await
    };
    assert_eq!(run(100, "together(of: $of) { id }").await.errors, []);
    assert_eq!(run(1, nested).await.errors, []);
    let same_time = "a: together(of: $of) { id } b: together(of: $of) { id }";
    assert_eq!(
        code(&run(1, same_time).await),
        Some(ErrorCode::TooManyInputValues)
    );
}

/// A dynamic schema counts what a static one does, though it reads a variable where it is.
#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_refuses_the_same_resolvers() {
    use graphql_turbo::dynamic::{Field, FieldFuture, InputValue, Object, Schema, TypeRef};

    const LIMIT: usize = 100_000;
    let field = |name: &str, waits: bool| {
        let field = Field::new(name, TypeRef::named(TypeRef::INT), move |ctx| {
            FieldFuture::new(async move {
                Calls::add(ctx.ctx);
                let of = ctx.args.try_get("of")?.list()?;
                if waits {
                    tokio::task::yield_now().await;
                }
                Ok(Some(Value::from(of.len())))
            })
        });
        field.argument(InputValue::new(
            "of",
            TypeRef::named_nn_list_nn(TypeRef::INT),
        ))
    };
    let node = Object::new("Node")
        .field(field("sum", false))
        .field(field("sumLater", true));
    let nodes = Field::new("nodes", TypeRef::named_nn_list_nn("Node"), |ctx| {
        FieldFuture::new(async move {
            let count = ctx.args.try_get("n")?.u64()?;
            Ok(Some(Value::List((0..count).map(Value::from).collect())))
        })
    });
    let nodes = nodes.argument(InputValue::new("n", TypeRef::named_nn(TypeRef::INT)));
    let schema = Schema::build("Query", None, None)
        .register(node)
        .register(Object::new("Query").field(nodes))
        .limit_input_values(LIMIT)
        .finish()
        .unwrap();

    let (request, calls) = numbers("sum");
    assert_eq!(schema.execute(request).await.errors, []);
    assert_eq!(calls.count(), 1_000);

    let (request, calls) = numbers("sumLater");
    let own = request.query.len() + NUMBERS + 1;
    let response = schema.execute(request).await;
    assert_eq!(code(&response), Some(ErrorCode::TooManyInputValues));
    assert_eq!(calls.count(), (LIMIT + own) / (NUMBERS + 1));
}
