//! A small request does not make the server do a lot.

#![cfg(feature = "resolvers")]

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

struct Item;

#[Object]
impl Item {
    async fn id(&self) -> i32 {
        1
    }

    async fn item(&self) -> Item {
        Item
    }

    async fn broken(&self) -> Result<Option<i32>> {
        Err("no".into())
    }
}

struct Query;

#[Object]
impl Query {
    async fn item(&self) -> Item {
        Item
    }

    async fn items(&self) -> Vec<Item> {
        (0..100).map(|_| Item).collect()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn items(&self) -> impl Stream<Item = Vec<Item>> {
        stream::iter([10, 10, 11]).map(|count| (0..count).map(|_| Item).collect())
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription)
}

/// The code of the only error, and its limit.
#[track_caller]
fn refusal(response: Response) -> (ErrorCode, usize) {
    assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    let error = serde_json::to_value(&response.errors[0]).unwrap();
    let limit = error["extensions"]["limit"].as_u64().unwrap();
    (response.errors[0].code.unwrap(), limit as usize)
}

/// `levels` fragments that each ask for the next one in two fields.
fn doubling(levels: usize) -> String {
    let mut query = format!("{{ item {{ ...F0 }} }} fragment F{levels} on Item {{ id }}");
    for at in 0..levels {
        let next = at + 1;
        query += &format!(
            " fragment F{at} on Item {{ a: item {{ ...F{next} }} b: item {{ ...F{next} }} }}"
        );
    }
    query
}

#[tokio::test]
async fn fragments_do_not_multiply_without_an_end() {
    let schema = build().limit_recursive_depth(100).finish().unwrap();
    let response = schema.execute(doubling(40)).await;
    assert_eq!(refusal(response), (ErrorCode::TooManySelections, 250_000));
}

#[tokio::test]
async fn selections_count_wherever_a_fragment_is_spread() {
    // The item and its spread, two fields with a spread in each of the fragments,
    // and the last one at the end of the four ways there.
    let selections = 2 + 4 + 2 * 4 + 4;
    let schema = build().limit_selections(selections).finish().unwrap();
    assert_eq!(schema.execute(doubling(2)).await.errors, []);
    let schema = build().limit_selections(selections - 1).finish().unwrap();
    assert_eq!(
        refusal(schema.execute(doubling(2)).await),
        (ErrorCode::TooManySelections, selections - 1)
    );
}

fn nested_introspection(lists: &[&str]) -> String {
    let nested = lists.iter().rev().fold("name".to_string(), |inner, list| {
        // The type of a field is behind one more name.
        match *list {
            "fields" | "inputFields" => format!("{list} {{ type {{ ofType {{ {inner} }} }} }}"),
            _ => format!("{list} {{ {inner} }}"),
        }
    });
    format!("{{ __schema {{ types {{ ...T }} }} }} fragment T on __Type {{ {nested} }}")
}

#[tokio::test]
async fn introspection_does_not_go_around_in_the_schema() {
    let schema = build().finish().unwrap();
    for lists in [&["fields", "fields"][..], &["possibleTypes", "interfaces"]] {
        let response = schema.execute(nested_introspection(lists)).await;
        assert_eq!(response.errors, []);
    }
    for lists in [
        &["fields", "fields", "fields"][..],
        &["possibleTypes", "interfaces", "possibleTypes"],
        &["inputFields", "interfaces", "fields", "possibleTypes"],
    ] {
        let response = schema.execute(nested_introspection(lists)).await;
        assert_eq!(refusal(response), (ErrorCode::IntrospectionTooDeep, 2));
    }
    let schema = build().limit_introspection_depth(3).finish().unwrap();
    let query = nested_introspection(&["fields", "fields", "fields"]);
    assert_eq!(schema.execute(query).await.errors, []);
}

/// Whether the response has `errors` errors and one that there are more.
#[track_caller]
fn assert_cut(response: &Response, errors: usize, limit: usize) {
    assert_eq!(response.errors.len(), errors + 1);
    let (last, others) = response.errors.split_last().unwrap();
    assert!(others.iter().all(|err| err.message == "no"));
    assert_eq!(last.code, Some(ErrorCode::TooManyExecutionErrors));
    let extensions = serde_json::to_value(last).unwrap()["extensions"].clone();
    assert_eq!(extensions["limit"], limit);
}

#[tokio::test]
async fn a_response_has_so_many_errors_only() {
    let query = "{ items { a: broken b: broken } }";
    let schema = build().limit_execution_errors(200).finish().unwrap();
    let response = schema.execute(query).await;
    assert_eq!(response.errors.len(), 200);
    assert!(response.errors.iter().all(|err| err.message == "no"));

    let schema = build().limit_execution_errors(199).finish().unwrap();
    let less = schema.execute(query).await;
    assert_cut(&less, 199, 199);
    assert_eq!(less.data, response.data);

    // There are 100 items.
    let aliases = (0..101)
        .map(|n| format!("a{n}: broken "))
        .collect::<String>();
    let schema = build().finish().unwrap();
    let response = schema.execute(format!("{{ items {{ {aliases} }} }}")).await;
    assert_cut(&response, 10_000, 10_000);
}

#[tokio::test]
async fn the_requests_of_a_batch_have_so_many_errors_only() {
    let schema = build().limit_execution_errors(250).finish().unwrap();
    let batch = BatchRequest::Batch(
        (0..4)
            .map(|_| Request::new("{ items { broken } }"))
            .collect(),
    );
    let BatchResponse::Batch(responses) = schema.execute_batch(batch).await else {
        panic!("one response");
    };
    let errors = responses.iter().map(|response| response.errors.len());
    assert_eq!(errors.collect::<Vec<_>>(), [100, 100, 51, 1]);
    assert_cut(&responses[2], 50, 250);
}

#[tokio::test]
async fn each_event_has_errors_of_its_own() {
    let schema = build().limit_execution_errors(10).finish().unwrap();
    let mut events = schema.execute_stream("subscription { items { broken } }");
    for _ in 0..2 {
        let event = events.next().await.unwrap();
        assert_eq!(event.errors.len(), 10);
        assert!(event.errors.iter().all(|err| err.message == "no"));
    }
    assert_cut(&events.next().await.unwrap(), 10, 10);
}
