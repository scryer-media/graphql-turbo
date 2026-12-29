// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the parts of an answer may use up: what one response may, all of them together.

#![cfg(all(feature = "resolvers", feature = "incremental-delivery"))]

use futures_util::StreamExt;
use graphql_turbo::*;

const TEXT: usize = 1000;

struct Query;

#[Object]
impl Query {
    async fn items(&self, count: usize) -> Vec<Item> {
        vec![Item { id: 1 }; count]
    }
}

#[derive(SimpleObject, Clone, Copy)]
#[graphql(complex)]
struct Item {
    id: i32,
}

#[ComplexObject]
impl Item {
    async fn text(&self) -> String {
        "x".repeat(TEXT)
    }

    #[graphql(batch)]
    async fn batched(items: &[&Self]) -> Vec<String> {
        vec!["x".repeat(TEXT); items.len()]
    }

    async fn fails(&self) -> Result<i32> {
        Err("no".repeat(TEXT / 2).into())
    }

    async fn broken(&self) -> Option<Result<i32>> {
        Some(Err("no".into()))
    }

    async fn text_after(&self, turns: usize) -> String {
        for _ in 0..turns {
            tokio::task::yield_now().await;
        }
        "x".repeat(TEXT)
    }

    async fn sum(&self, of: Vec<i32>) -> Option<i32> {
        // It holds its argument while the others are asked.
        tokio::task::yield_now().await;
        Some(of.iter().sum())
    }

    async fn looks(&self, ctx: &Context<'_>) -> Option<Item> {
        assert_eq!(ctx.field().selection_set().count(), 1000);
        None
    }
}

type Schema = graphql_turbo::Schema<Query, EmptyMutation, EmptySubscription>;

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

/// The codes of the errors that parts were completed with, and those of their fields.
async fn codes(schema: &Schema, request: Request) -> [Vec<Option<ErrorCode>>; 2] {
    let all: Vec<_> = schema
        .execute_stream(request.accept_parts())
        .collect()
        .await;
    assert_eq!(all[0].errors, []);
    let (mut told, mut completed) = (0, 0);
    let mut codes = [vec![], vec![]];
    for delivery in all.iter().filter_map(Response::delivery) {
        told += delivery.pending.len();
        completed += delivery.completed.len();
        let ends = delivery.completed.iter().flat_map(|part| &part.errors);
        codes[0].extend(ends.map(|err| err.code));
        let fields = delivery.incremental.iter().flat_map(|part| &part.errors);
        codes[1].extend(fields.map(|err| err.code));
    }
    assert!(told > 0);
    assert_eq!(told, completed);
    codes
}

/// Parts with so many items each, in every way in which there can be parts.
fn in_parts(counts: &[usize], fields: &str) -> [String; 3] {
    let write = |part: &dyn Fn(usize, usize) -> String| -> String {
        let parts = counts.iter().enumerate();
        parts.map(|(at, count)| part(at, *count)).collect()
    };
    [
        write(&|at, count| {
            format!("... @defer {{ i{at}: items(count: {count}) {{ {fields} }} }} ")
        }),
        write(&|at, count| format!("i{at}: items(count: {count}) @stream {{ {fields} }} ")),
        // A part for each item.
        write(&|at, count| {
            format!("i{at}: items(count: {count}) {{ __typename ... @defer {{ {fields} }} }} ")
        }),
    ]
}

/// One part does not use the limit up. Of two that do so together, one ends with the error,
/// which is the only one it has.
async fn together(schema: &Schema, count: usize, fields: &str, code: ErrorCode) {
    for (at, query) in in_parts(&[count], fields).into_iter().enumerate() {
        let [ends, _] = codes(schema, format!("{{ {query} }}").into()).await;
        assert_eq!(ends, [], "{at}");
    }
    for (at, query) in in_parts(&[count; 2], fields).into_iter().enumerate() {
        let [ends, _] = codes(schema, format!("{{ {query} }}").into()).await;
        assert!(!ends.is_empty(), "{at}");
        assert!(ends.iter().all(|end| *end == Some(code)), "{at}: {ends:?}");
        // Those that were sent before that stay as they are.
        assert!(ends.len() < 2 * count, "{at}");
    }
}

#[tokio::test]
async fn parts_are_as_long_as_one_response_together() {
    let schema = build().limit_response_bytes(1150 * TEXT).finish().unwrap();
    together(&schema, 600, "text", ErrorCode::ResponseTooLarge).await;
    together(&schema, 600, "batched", ErrorCode::ResponseTooLarge).await;
}

/// What the first response has counts as well.
#[tokio::test]
async fn a_part_is_as_long_as_the_first_response_leaves_it() {
    let schema = build().limit_response_bytes(10 * TEXT).finish().unwrap();
    for (count, expected) in [(2, vec![]), (6, vec![Some(ErrorCode::ResponseTooLarge)])] {
        let query = format!(
            "{{ now: items(count: 6) {{ text }} \
             ... @defer {{ later: items(count: {count}) {{ text }} }} }}"
        );
        let [ends, _] = codes(&schema, query.into()).await;
        assert_eq!(ends, expected);
    }
}

#[tokio::test]
async fn parts_have_as_many_errors_as_one_response_together() {
    let schema = build().limit_execution_errors(1000).finish().unwrap();
    together(&schema, 600, "broken", ErrorCode::TooManyExecutionErrors).await;
}

#[tokio::test]
async fn parts_look_at_as_many_selections_as_one_response_together() {
    let fields = (0..1000).map(|at| format!("f{at}: __typename "));
    let fields = format!("looks {{ {} }}", fields.collect::<String>());
    // About 2^20 of them do not count.
    let schema = build().limit_response_bytes(800_000).finish().unwrap();
    together(
        &schema,
        1000,
        &fields,
        ErrorCode::TooManyLookaheadSelections,
    )
    .await;
}

/// Resolvers that wait hold their arguments, in whichever part they are.
#[tokio::test]
async fn parts_hold_as_many_values_as_one_response_together() {
    let schema = build().limit_input_values(9_000).finish().unwrap();
    let request = |query: &str| {
        let variables = Variables::from_value(value!({ "of": (vec![1; 1000]) }));
        Request::new(format!("query($of: [Int!]!) {{ {query} }}")).variables(variables)
    };
    for query in in_parts(&[6], "sum(of: $of)") {
        assert_eq!(codes(&schema, request(&query)).await, [[], []]);
    }
    for query in in_parts(&[6, 6], "sum(of: $of)") {
        let [ends, fields] = codes(&schema, request(&query)).await;
        assert_eq!(ends, []);
        assert_eq!(fields, [Some(ErrorCode::TooManyInputValues); 2], "{query}");
    }
}

/// All of an answer is within the limit, also with what the parts that are refused end with.
/// Only what is around each response, and not around a part, comes on top.
#[tokio::test]
async fn an_answer_in_parts_is_not_longer_than_the_limit() {
    const AROUND: usize = r#"{"pending":[],"incremental":[],"completed":[],"hasNext":false}"#.len();
    const LIMIT: usize = 5_000_000;
    let run = async |builder: SchemaBuilder<_, _, _>, query: &str| {
        let schema: Schema = builder.finish().unwrap();
        let all = schema.execute_stream(Request::new(query).accept_parts());
        let all: Vec<_> = all.collect().await;
        let sizes = all.iter().map(|it| serde_json::to_vec(it).unwrap().len());
        let sent = sizes.sum::<usize>();
        let parts = all.iter().filter_map(Response::delivery);
        let ends = parts.flat_map(|it| &it.completed);
        let codes = ends.flat_map(|it| &it.errors).filter_map(|err| err.code);
        (sent, all.len() * AROUND, codes.collect::<Vec<_>>())
    };
    for (fields, code) in [
        ("text", ErrorCode::ResponseTooLarge),
        ("batched", ErrorCode::ResponseTooLarge),
        // Each of these ends its part with an error of its own.
        ("fails", ErrorCode::ResponseTooLarge),
        ("batched fails", ErrorCode::ResponseTooLarge),
        ("broken", ErrorCode::TooManyExecutionErrors),
    ] {
        let query = format!("{{ items(count: 10000) {{ __typename ... @defer {{ {fields} }} }} }}");
        let builder = build().limit_response_bytes(LIMIT);
        let builder = match code {
            ErrorCode::TooManyExecutionErrors => builder.limit_execution_errors(10),
            _ => builder.limit_execution_errors(100_000),
        };
        let (sent, around, codes) = run(builder, &query).await;
        assert!(codes.len() > 1000, "{fields}: {}", codes.len());
        assert_eq!(codes[0], code, "{fields}");
        assert!(sent <= LIMIT + around, "{fields}: {sent}");
    }

    // There is no room for the parts to end, so there are none.
    let query = "{ items(count: 10000) { __typename ... @defer { text } } }";
    let (sent, ..) = run(build().limit_response_bytes(1_000_000), query).await;
    assert!(sent < 1000, "{sent}");

    // What a part does not need to end is there for the next ones.
    let query = "{ items(count: 10000) @stream { __typename ... @defer { id } } }";
    let (_, _, codes) = run(build().limit_response_bytes(LIMIT), query).await;
    assert_eq!(codes, []);
}

/// A fragment that fails does not make room for more than there was before it.
#[tokio::test]
async fn a_part_that_fails_leaves_no_more_room() {
    const LIMIT: usize = 1000 * TEXT;
    let schema = build().limit_response_bytes(LIMIT).finish().unwrap();
    let query = "{ one: items(count: 1) { id } now: items(count: 300) { text }
        ... @defer {
            one: items(count: 1) { fails }
            items(count: 700) {
                sum(of: []) ... @defer { a: id c: id } ... @defer { b: id c: id }
            }
        }
        ... @defer { last: items(count: 750) { textAfter(turns: 50) } } }";
    let [ends, _] = codes(&schema, query.into()).await;
    assert_eq!(ends, [None, Some(ErrorCode::ResponseTooLarge)]);
}

/// An error that ends a part is one of the errors of the answer.
#[tokio::test]
async fn errors_that_end_parts_have_a_limit() {
    let schema = build().limit_execution_errors(10).finish().unwrap();
    for (query, sent) in [
        (
            "{ items(count: 50) { __typename ... @defer { fails } } }",
            10,
        ),
        (
            "{ items(count: 50) { __typename ... @defer { batched fails } } }",
            0,
        ),
    ] {
        let [ends, _] = codes(&schema, query.into()).await;
        assert_eq!(ends.len(), 50);
        assert_eq!(ends.iter().filter(|end| end.is_none()).count(), sent);
        let code = Some(ErrorCode::TooManyExecutionErrors);
        assert!(ends[sent..].iter().all(|end| *end == code), "{ends:?}");
    }
}
