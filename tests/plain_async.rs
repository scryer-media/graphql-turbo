// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Resolvers that are `async fn`s and never wait. They are called like plain
//! functions, and nothing may be different because of it.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::*;

macro_rules! waits_inside {
    ($value:expr) => {{
        tokio::task::yield_now().await;
        $value
    }};
}

#[derive(Clone, Default)]
struct Calls(Arc<AtomicUsize>);

impl Calls {
    fn next(&self) -> usize {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Item {
    number: i32,
    #[graphql(skip)]
    calls: Calls,
}

#[ComplexObject]
impl Item {
    /// Twice the number.
    async fn twice(&self) -> i32 {
        self.calls.next();
        self.number * 2
    }

    async fn odd(&self) -> Result<i32> {
        self.calls.next();
        if self.number % 2 == 1 {
            Ok(self.number)
        } else {
            Err(format!("{} is even", self.number).into())
        }
    }

    async fn odd_or_null(&self, ctx: &Context<'_>) -> Option<Result<i32>> {
        Some(self.odd(ctx).await)
    }

    async fn me(&self) -> &Self {
        self.calls.next();
        self
    }

    async fn waits(&self) -> i32 {
        waits_inside!(self.number)
    }

    async fn waits_in_list(&self) -> Vec<i32> {
        self.calls.next();
        vec![waits_inside!(self.number)]
    }

    async fn no_number(&self) -> Option<f64> {
        None
    }
}

struct Query(Calls);

#[Object]
impl Query {
    async fn items(&self) -> Vec<Item> {
        (1..4).map(|number| self.item(number)).collect()
    }

    async fn items_or_null(&self) -> Vec<Option<Item>> {
        (1..4).map(|number| Some(self.item(number))).collect()
    }

    /// Adds them.
    async fn sum(&self, mut a: i32, #[graphql(default = 3)] b: i32, r#type: Option<i32>) -> i32 {
        a += b;
        a + r#type.unwrap_or_default()
    }

    async fn from_context(&self, ctx: &Context<'_>) -> Result<String> {
        let path = ctx.path_node.map(|path| path.to_string_vec());
        Ok(path.ok_or("no path")?.join("."))
    }

    #[deprecated]
    async fn old(&self) -> bool {
        true
    }

    async fn calls_others(&self, ctx: &Context<'_>) -> i32 {
        #[allow(deprecated)]
        let old = self.old(ctx).await;
        i32::from(old) + self.sum(ctx, 1, 2, Some(3)).await
    }
}

impl Query {
    fn item(&self, number: i32) -> Item {
        Item {
            number,
            calls: self.0.clone(),
        }
    }
}

fn schema() -> (Schema<Query, EmptyMutation, EmptySubscription>, Calls) {
    let calls = Calls::default();
    let schema = Schema::new(Query(calls.clone()), EmptyMutation, EmptySubscription).unwrap();
    (schema, calls)
}

#[tokio::test]
async fn values_and_arguments() {
    let (schema, _) = schema();
    let query = "{ sum(a: 1) all: sum(a: 1, b: 2, type: 3) where: fromContext old }";
    let response = schema.execute(query).await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "sum": 4, "all": 6, "where": "where", "old": true })
    );
    assert!(schema.sdl().contains("\"\"\"\n\tAdds them.\n\t\"\"\""));
}

#[tokio::test]
async fn the_method_can_be_called() {
    let (schema, _) = schema();
    let response = schema.execute("{ callsOthers }").await;
    assert_eq!(response.data, value!({ "callsOthers": 7 }));
}

/// Every resolver runs once, also when another field of the object waits, which
/// is only known when it does.
#[tokio::test]
async fn a_resolver_runs_once() {
    for (fields, expected) in [
        ("twice", 3),
        ("twice me { number twice }", 9),
        ("twice waits", 3),
        ("twice waits me { waits twice }", 9),
        ("twice waitsInList me { me { waitsInList } }", 15),
        ("me { me { me { waits } } }", 9),
    ] {
        for list in ["items", "itemsOrNull"] {
            let (schema, calls) = schema();
            // The second time the plan is known.
            let query = format!("{{ {list} {{ number {fields} }} again: {list} {{ {fields} }} }}");
            let response = schema.execute(&query).await;
            assert_eq!(response.errors, [], "{query}");
            assert_eq!(calls.0.load(Ordering::SeqCst), 2 * expected, "{query}");
        }
    }
}

#[tokio::test]
async fn fields_keep_their_order() {
    let (schema, _) = schema();
    for (fields, expected) in [
        (
            "number twice waits last: twice",
            r#"{"number":3,"twice":6,"waits":3,"last":6}"#,
        ),
        (
            "waitsInList noNumber me { __typename waits number } twice",
            r#"{"waitsInList":[3],"noNumber":null,"me":{"__typename":"Item","waits":3,"number":3},"twice":6}"#,
        ),
    ] {
        let query = format!("{{ items {{ {fields} }} }}");
        let response = schema.execute(&query).await;
        assert_eq!(response.errors, [], "{query}");
        let json = serde_json::to_string(&response).unwrap();
        assert!(json.contains(expected), "{json}");
    }
}

#[tokio::test]
async fn errors_and_null() {
    let (schema, _) = schema();
    for wait in ["", "waits"] {
        let response = schema
            .execute(&format!("{{ items {{ number oddOrNull {wait} }} }}"))
            .await;
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "2 is even");
        assert_eq!(
            serde_json::to_value(response.errors[0].path()).unwrap(),
            serde_json::json!(["items", 1, "oddOrNull"])
        );
        let data = serde_json::to_value(&response.data).unwrap();
        assert_eq!(data["items"][1]["oddOrNull"], serde_json::Value::Null);
        assert_eq!(data["items"][2]["oddOrNull"], 3);

        let response = schema
            .execute(&format!("{{ itemsOrNull {{ me {{ {wait} odd }} }} }}"))
            .await;
        assert_eq!(response.errors.len(), 1);
        assert_eq!(
            serde_json::to_value(response.errors[0].path()).unwrap(),
            serde_json::json!(["itemsOrNull", 1, "me", "odd"])
        );
        let data = serde_json::to_value(&response.data).unwrap();
        assert_eq!(data["itemsOrNull"][1], serde_json::Value::Null, "{data}");
        assert_eq!(data["itemsOrNull"][2]["me"]["odd"], 3, "{data}");

        let response = schema
            .execute(&format!("{{ items {{ me {{ {wait} odd }} }} }}"))
            .await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1);
    }
}

/// What a selection asks for is known from the selection itself, however many
/// others have the same key, or are of the same type.
#[tokio::test]
async fn places_with_the_same_key_are_kept_apart() {
    let schema = Schema::build(Query(Calls::default()), EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions {
            entries: 1,
            ..Default::default()
        })
        .finish()
        .unwrap();
    let query = "{
        a: items { a: me { a: number } b: me { a: twice } }
        b: items { a: me { a: twice a2: number } b: me { b: number } }
    }";
    for _ in 0..2 {
        let response = schema.execute(query).await;
        assert_eq!(response.errors, []);
        let data = serde_json::to_value(&response.data).unwrap();
        assert_eq!(
            data["a"][2],
            serde_json::json!({ "a": { "a": 3 }, "b": { "a": 6 } })
        );
        assert_eq!(
            data["b"][2],
            serde_json::json!({ "a": { "a": 6, "a2": 3 }, "b": { "b": 3 } })
        );
    }
}
