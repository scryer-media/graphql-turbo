// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Each input value that is read counts for as long as it is held, however little it is and
//! whoever reads it.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[path = "support/items.rs"]
mod items;
use items::items;

#[derive(InputObject)]
struct Filter {
    by: i32,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Row {
    id: i32,
}

#[ComplexObject]
impl Row {
    #[graphql(batch)]
    async fn both(rows: &[&Self], by: i32) -> Vec<i32> {
        vec![by; rows.len()]
    }
}

/// Its resolvers wait, so all of them hold their arguments at once.
struct Item;

#[Object]
impl Item {
    async fn plus(&self, by: i32) -> Option<i32> {
        tokio::task::yield_now().await;
        Some(by)
    }

    async fn is(&self, it: bool) -> Option<bool> {
        tokio::task::yield_now().await;
        Some(it)
    }

    async fn sum(&self, numbers: Vec<i32>) -> Option<i32> {
        tokio::task::yield_now().await;
        Some(numbers.into_iter().sum())
    }

    async fn filtered(&self, filter: Filter) -> Option<i32> {
        tokio::task::yield_now().await;
        Some(filter.by)
    }

    async fn texts(&self, list: Vec<String>) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(list.len())
    }

    async fn nested(&self, list: Vec<Vec<Option<i64>>>) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(list.len())
    }

    async fn filters(&self, list: Vec<Filter>) -> Option<usize> {
        tokio::task::yield_now().await;
        Some(list.len())
    }
}

struct Query;

#[Object]
impl Query {
    async fn items(&self) -> Vec<Item> {
        (0..100).map(|_| Item).collect()
    }

    async fn rows(&self) -> Vec<Row> {
        (0..100).map(|id| Row { id }).collect()
    }
}

fn schema(limit: usize) -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_input_values(limit)
        .finish()
        .unwrap()
}

async fn run(limit: usize, query: &str, variables: Value) -> Response {
    let request = Request::new(query).variables(Variables::from_value(variables));
    schema(limit).execute(request).await
}

/// All errors say that there are too many values, and there are so many of them.
#[track_caller]
fn assert_refused(response: &Response, times: usize) {
    assert_eq!(
        response.errors.len(),
        times,
        "{:?}",
        response.errors.first()
    );
    let code = Some(ErrorCode::TooManyInputValues);
    assert!(response.errors.iter().all(|err| err.code == code));
}

/// The request may read one more for each item of its document.
#[tokio::test]
async fn single_values_count() {
    for query in [
        "{ items { plus(by: 1) } }",
        "{ items { is(it: true) } }",
        "{ items { ...F } } fragment F on Item { plus(by: 1) }",
    ] {
        let spare = 100 - items(query);
        assert_eq!(run(spare, query, value!({})).await.errors, [], "{query}");
        assert_refused(&run(spare - 1, query, value!({})).await, 1);
        assert_refused(&run(0, query, value!({})).await, spare);
    }
    // The variable counts once more, as the request has it.
    let query = "query($n: Int!) { items { plus(by: $n) } }";
    let spare = 100 - items(query) - 1;
    let one = value!({ "n": 1 });
    assert_eq!(run(spare, query, one.clone()).await.errors, []);
    assert_refused(&run(spare - 1, query, one).await, 1);
}

#[tokio::test]
async fn a_few_values_count_as_much_as_many() {
    for numbers in [1, 14, 15, 16, 40] {
        let list = vec!["1"; numbers].join(",");
        let query = format!("{{ items {{ sum(numbers: [{list}]) }} }}");
        let all = 100 * (numbers + 1);
        let spare = all - items(&query);
        assert_eq!(run(spare, &query, value!({})).await.errors, []);
        assert_refused(&run(spare - 1, &query, value!({})).await, 1);

        let query = "query($n: [Int!]!) { items { sum(numbers: $n) } }";
        let variables = value!({ "n": (vec![1; numbers]) });
        let spare = all - items(query) - (numbers + 1);
        assert_eq!(run(spare, query, variables.clone()).await.errors, []);
        assert_refused(&run(spare - 1, query, variables).await, 1);
    }
}

/// The list is one, and so is each value in it. A text counts one more for each 64 bytes,
/// and an object one for each name.
#[tokio::test]
async fn what_is_in_a_list_counts() {
    let long = "x".repeat(128);
    for (field, ty, list, literal, weight) in [
        (
            "texts",
            "String!",
            value!(["a", ""]),
            r#"["a", ""]"#.to_owned(),
            3,
        ),
        (
            "texts",
            "String!",
            value!(["a", (long.clone())]),
            format!(r#"["a", "{long}"]"#),
            5,
        ),
        (
            "nested",
            "[Int]!",
            value!([[1, null, 3], [], [4]]),
            "[[1, null, 3], [], [4]]".to_owned(),
            8,
        ),
        (
            "filters",
            "Filter!",
            value!([{"by": 1}, {"by": 2}]),
            "[{by: 1}, {by: 2}]".to_owned(),
            7,
        ),
    ] {
        let all = 100 * weight;
        let query = format!("{{ items {{ {field}(list: {literal}) }} }}");
        let spare = all - items(&query);
        assert_eq!(run(spare, &query, value!({})).await.errors, [], "{query}");
        assert_refused(&run(spare - 1, &query, value!({})).await, 1);

        // The variable counts once more, as the request has it.
        let query = format!("query($n: [{ty}]!) {{ items {{ {field}(list: $n) }} }}");
        let variables = value!({ "n": list });
        let spare = all - items(&query) - weight;
        let response = run(spare, &query, variables.clone()).await;
        assert_eq!(response.errors, [], "{query}");
        assert_refused(&run(spare - 1, &query, variables).await, 1);
    }
}

#[tokio::test]
async fn values_of_aliases_and_objects_add_up() {
    let query = "{ items { a: plus(by: 1) b: plus(by: 2) filtered(filter: {by: 1}) } }";
    // The object, its field and the value.
    let spare = 100 * (1 + 1 + 3) - items(query);
    assert_eq!(run(spare, query, value!({})).await.errors, []);
    assert_refused(&run(spare - 1, query, value!({})).await, 1);
}

#[tokio::test]
async fn requests_of_a_batch_add_up() {
    let list = vec!["1"; 14].join(",");
    let query = format!("{{ items {{ sum(numbers: [{list}]) }} }}");
    let requests = |count| BatchRequest::Batch((0..count).map(|_| Request::new(&query)).collect());
    let schema = schema(1500);
    let BatchResponse::Batch(responses) = schema.execute_batch(requests(1)).await else {
        panic!("one response");
    };
    assert_eq!(responses[0].errors, []);
    let BatchResponse::Batch(responses) = schema.execute_batch(requests(3)).await else {
        panic!("one response");
    };
    let refused = |response: &Response| response.errors.last().and_then(|err| err.code);
    assert_eq!(refused(&responses[2]), Some(ErrorCode::TooManyInputValues));
}

/// The arguments of a field that is resolved for all objects together are read once.
#[tokio::test]
async fn a_batch_field_reads_its_arguments_once() {
    let query = "{ rows { both(by: 1) } }";
    assert_eq!(run(0, query, value!({})).await.errors, []);
}
