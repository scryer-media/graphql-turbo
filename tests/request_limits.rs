//! A small request does not make the server do a lot.

#![cfg(feature = "resolvers")]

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
}

struct Query;

#[Object]
impl Query {
    async fn item(&self) -> Item {
        Item
    }
}

fn build() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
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
