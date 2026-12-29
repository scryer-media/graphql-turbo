// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the cursors of a page look like in a response, and what they cost.

#![cfg(feature = "resolvers")]

use graphql_turbo::{connection::*, *};
use serde::{Deserialize, Serialize};

#[allow(dead_code)] // Only the allocations are looked at.
#[path = "support/counting.rs"]
mod counting;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Position {
    id: u64,
    name: String,
}

fn position(id: u64) -> OpaqueCursor<Position> {
    let name = "a \"name\" é".to_string();
    OpaqueCursor(Position { id, name })
}

struct Query;

/// The first edges with a cursor of one type. The type of the node makes the
/// name of the connection.
fn page<C: CursorType + Send + Sync, Node: OutputType + Default>(
    size: u64,
    cursor: impl Fn(u64) -> C,
) -> Connection<C, Node> {
    let mut page = Connection::new(false, false);
    page.edges
        .extend((0..size).map(|id| Edge::new(cursor(id), Node::default())));
    page
}

#[Object]
impl Query {
    async fn opaque(&self, size: u64) -> Connection<OpaqueCursor<Position>, u64> {
        page(size, position)
    }

    async fn numbers(&self, size: u64) -> Connection<OpaqueCursor<u64>, f64> {
        page(size, OpaqueCursor)
    }

    async fn plain(&self, size: u64) -> Connection<u64, bool> {
        page(size, |id| id)
    }

    async fn texts(&self, size: u64) -> Connection<String, String> {
        page(size, |id| format!("\"{id}\""))
    }

    async fn after(&self, after: Option<String>) -> Result<u64> {
        query_with(after, None, None, None, |after, _, _, _| async move {
            Ok::<_, Error>(
                after.map_or(0, |OpaqueCursor(position): OpaqueCursor<Position>| {
                    position.id
                }),
            )
        })
        .await
    }
}

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

/// The cursor in a list is the same text as the one in the page info, which is
/// what `encode_cursor` gives.
#[tokio::test]
async fn a_cursor_is_the_same_everywhere() {
    let schema = schema();
    for (field, last) in [
        ("opaque", position(2).encode_cursor().unwrap()),
        ("numbers", "Mg".to_string()),
        ("plain", "2".to_string()),
        ("texts", "\"2\"".to_string()),
    ] {
        let query = format!(
            "{{ page: {field}(size: 3) {{ edges {{ cursor }} pageInfo {{ endCursor }} }} }}"
        );
        let response = schema.execute(&query).await;
        assert!(response.is_ok(), "{response:?}");
        let json: serde_json::Value = serde_json::from_slice(&response.to_json()).unwrap();
        let page = &json["data"]["page"];
        assert_eq!(page["edges"][2]["cursor"], *last);
        assert_eq!(page["pageInfo"]["endCursor"], *last);
    }
    assert_eq!(
        position(2).encode_cursor().unwrap(),
        "eyJpZCI6MiwibmFtZSI6ImEgXCJuYW1lXCIgw6kifQ"
    );
}

/// A page of cursors takes no more allocations than one of numbers, except for
/// the text of the response, which is longer and grows a few times more.
#[tokio::test]
async fn cursors_are_written_in_place() {
    let schema = schema();
    for page in ["opaque", "numbers", "plain", "texts"] {
        let mut costs = Vec::new();
        for selected in ["node", "cursor"] {
            let query = format!("{{ {page}(size: 1000) {{ edges {{ {selected} }} }} }}");
            // The first request also makes what is kept for the next ones.
            assert!(schema.execute(&query).await.is_ok());
            let start = counting::Start::now();
            let response = schema.execute(&query).await;
            costs.push(start.cost().allocations);
            assert!(response.is_ok(), "{:?}", response.errors);
        }
        assert!(costs[1] <= costs[0] + 10, "{page}: {costs:?}");
    }
}

#[tokio::test]
async fn cursors_come_back() {
    let schema = schema();
    let after = async |cursor: &str| {
        let query = format!("{{ after(after: {cursor:?}) }}");
        schema.execute(&query).await
    };
    let response = after(&position(77).encode_cursor().unwrap()).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "after": 77 })
    );

    for cursor in ["secret", "secret!", "eyJpZCI6MiwibmFtZSI6IiJ9=", "MR", "a"] {
        let response = after(cursor).await;
        let text = json::to_string(&response).unwrap();
        assert_eq!(response.errors.len(), 1, "{cursor}");
        assert!(!text.contains("secret"), "{text}");
    }
}

/// `[]` in a cursor is less than three bytes, and a value of its own in memory.
#[tokio::test]
async fn a_cursor_has_so_many_values_only() {
    type Any = OpaqueCursor<serde_json::Value>;

    // The list is one of them.
    let cursor = |values: usize| {
        let list = serde_json::Value::from(vec![serde_json::Value::from(0); values - 1]);
        OpaqueCursor(list).encode_cursor().unwrap()
    };
    let OpaqueCursor(list) = Any::decode_cursor(&cursor(10_000)).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 9_999);
    let err = Any::decode_cursor(&cursor(10_001)).err().unwrap();
    assert_eq!(err.downcast_ref(), Some(&OpaqueCursorError::TooManyValues));
    let err = Any::decode_cursor("*").err().unwrap();
    assert_eq!(err.downcast_ref(), Some(&OpaqueCursorError::Base64));

    let after = Some(cursor(10_001));
    let page = query_with(after, None, None, None, |after: Option<Any>, _, _, _| {
        std::future::ready(Ok::<_, Error>(after.is_some()))
    });
    assert_eq!(page.await.unwrap_err().code, Some(ErrorCode::BadUserInput));
}

/// A cursor that cannot be written is an error at its field, and not an empty
/// cursor, which is one that a client would send back.
#[tokio::test]
async fn a_cursor_without_text_is_an_error() {
    type Pairs = std::collections::BTreeMap<(i32, i32), i32>;

    struct Query;

    #[Object]
    impl Query {
        async fn page(&self) -> Connection<OpaqueCursor<Pairs>, i32> {
            page(2, |id| OpaqueCursor(Pairs::from([((1, 2), id as i32)])))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (query, path) in [
        (
            "{ page { edges { cursor } } }",
            serde_json::json!(["page", "edges", 0, "cursor"]),
        ),
        (
            "{ page { pageInfo { endCursor } } }",
            serde_json::json!(["page", "pageInfo"]),
        ),
    ] {
        let response = serde_json::to_value(schema.execute(query).await).unwrap();
        assert_eq!(response["data"], serde_json::Value::Null);
        assert_eq!(response["errors"].as_array().unwrap().len(), 1);
        assert_eq!(response["errors"][0]["path"], path);
        assert_eq!(
            response["errors"][0]["message"],
            "A cursor cannot represent the value."
        );
    }
    let response = schema.execute("{ page { edges { node } } }").await;
    assert_eq!(response.errors, []);
}
