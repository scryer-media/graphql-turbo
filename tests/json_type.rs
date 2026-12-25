// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use std::collections::HashMap;

use graphql_turbo::*;

#[tokio::test]
pub async fn test_json_scalar() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct MyData(HashMap<String, i32>);

    #[derive(serde::Serialize, Clone)]
    struct MyDataOutput(HashMap<String, i32>);

    struct Query {
        data: MyDataOutput,
    }

    #[Object]
    impl Query {
        async fn data(&self) -> Json<MyData> {
            let mut items = HashMap::new();
            items.insert("a".to_string(), 10);
            items.insert("b".to_string(), 20);
            Json(MyData(items))
        }

        async fn data_output(&self) -> Json<&MyDataOutput> {
            Json(&self.data)
        }

        async fn data_output_clone(&self) -> Json<MyDataOutput> {
            Json(self.data.clone())
        }
    }

    let schema = Schema::new(
        Query {
            data: {
                let mut items = HashMap::new();
                items.insert("a".to_string(), 10);
                items.insert("b".to_string(), 20);
                MyDataOutput(items)
            },
        },
        EmptyMutation,
        EmptySubscription,
    )
    .unwrap();
    let query = r#"{ data dataOutput dataOutputClone }"#;
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "data": { "a": 10, "b": 20},
            "dataOutput": { "a": 10, "b": 20},
            "dataOutputClone": { "a": 10, "b": 20},
        })
    );
}

/// All types of the scalar in one schema.
#[tokio::test]
async fn a_schema_has_the_scalar_once() {
    struct Query;

    #[Object]
    impl Query {
        async fn any(&self, value: Json<Value>) -> Json<Value> {
            value
        }

        async fn list(&self, value: Json<Vec<i32>>) -> Json<Vec<i32>> {
            value
        }

        #[cfg(feature = "serde_json")]
        async fn other(&self, value: serde_json::Value) -> serde_json::Value {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    let scalar = "\"\"\"\nA scalar that can represent any JSON value.\n\"\"\"\nscalar JSON\n";
    assert_eq!(sdl.matches(scalar).count(), 1, "{sdl}");
    assert_eq!(sdl.matches("scalar JSON").count(), 1, "{sdl}");

    let response = schema
        .execute("{ any(value: {a: [1, null]}) list(value: [1]) }")
        .await;
    let expected = value!({ "any": { "a": [1, null] }, "list": [1] });
    assert_eq!(response.into_result().unwrap().data, expected);
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_it() {
    use graphql_turbo::dynamic::*;

    let field = Field::new("same", TypeRef::named(TypeRef::JSON), |ctx| {
        FieldFuture::new(async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) })
    });
    let value = InputValue::new("value", TypeRef::named(TypeRef::JSON));
    let query = Object::new("Query").field(field.argument(value));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    assert!(schema.sdl().contains("scalar JSON"));
    let response = schema.execute("{ same(value: {a: [1, null]}) }").await;
    let expected = value!({ "same": { "a": [1, null] } });
    assert_eq!(response.into_result().unwrap().data, expected);
}
