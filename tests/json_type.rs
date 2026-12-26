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

/// Values that are not of the type that is read.
mod refused {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Pin(u32);

    scalar!(Pin);

    /// Its own error has the value.
    #[derive(Serialize)]
    struct Loud(String);

    impl<'de> Deserialize<'de> for Loud {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let text = String::deserialize(deserializer)?;
            Err(D::Error::custom(format_args!("no name: {text}")))
        }
    }

    scalar!(Loud);

    struct Query;

    #[Object]
    #[allow(unused_variables)]
    impl Query {
        async fn json(&self, pin: Json<u32>) -> bool {
            true
        }

        async fn scalar(&self, pin: Pin) -> bool {
            true
        }

        async fn hash(&self, pins: HashMap<u8, u32>) -> bool {
            true
        }

        async fn tree(&self, pins: BTreeMap<u8, u32>) -> bool {
            true
        }

        async fn loud(&self, name: Loud) -> bool {
            true
        }

        async fn secret_json(&self, #[graphql(secret)] pin: Json<u32>) -> bool {
            true
        }

        async fn secret_scalar(&self, #[graphql(secret)] pin: Pin) -> bool {
            true
        }

        async fn secret_hash(&self, #[graphql(secret)] pins: HashMap<u8, u32>) -> bool {
            true
        }

        async fn secret_tree(&self, #[graphql(secret)] pins: BTreeMap<u8, u32>) -> bool {
            true
        }

        async fn secret_loud(&self, #[graphql(secret)] name: Loud) -> bool {
            true
        }

        async fn secret_json_loud(&self, #[graphql(secret)] name: Json<Loud>) -> bool {
            true
        }
    }

    async fn message(request: impl Into<Request>) -> String {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let mut errors = schema.execute(request).await.errors;
        assert_eq!(errors.len(), 1, "{errors:?}");
        errors.remove(0).message
    }

    #[tokio::test]
    async fn the_error_has_the_kind_of_the_value() {
        for (value, reason) in [
            ("\"hunter2\"", "invalid type: string"),
            ("HUNTER", "invalid type: string"),
            ("true", "invalid type: boolean"),
            ("4321000000000", "invalid value: integer"),
            ("-4321", "invalid value: integer"),
            ("43.21", "invalid type: floating point number"),
            ("[4321]", "invalid type: sequence"),
            ("{ hunter: 2 }", "invalid type: map"),
        ] {
            // A type of `scalar!` is checked before the operation runs.
            let pin = "Invalid value for argument \"pin\", expected type \"Pin\"";
            for (field, start) in [
                ("json", "Failed to parse \"JSON\""),
                ("secretJson", "Failed to parse \"JSON\""),
                ("scalar", pin),
                ("secretScalar", pin),
            ] {
                assert_eq!(
                    message(format!("{{ {field}(pin: {value}) }}")).await,
                    format!("{start}: {reason}, expected u32")
                );
            }
        }
    }

    #[tokio::test]
    async fn the_error_of_a_map_has_no_value() {
        let query = |field: &str| format!("query($pins: JSONObject!) {{ {field}(pins: $pins) }}");
        for (field, key) in [
            ("hash", "invalid digit found in string"),
            ("tree", "invalid digit found in string"),
            // What it says is up to the type of the key.
            ("secretHash", "<secret>"),
            ("secretTree", "<secret>"),
        ] {
            let request = Request::new(query(field)).variables(Variables::from_value(
                value!({ "pins": { "1": "hunter2" } }),
            ));
            assert_eq!(
                message(request).await,
                "Failed to parse \"JSONObject\": object value: invalid type: string, expected u32"
            );
            let request = Request::new(query(field))
                .variables(Variables::from_value(value!({ "pins": { "hunter2": 1 } })));
            assert_eq!(
                message(request).await,
                format!("Failed to parse \"JSONObject\": object key: {key}")
            );
        }
    }

    #[tokio::test]
    async fn a_message_of_the_type_is_cut_and_hidden() {
        assert_eq!(
            message("{ loud(name: \"hunter2\\n\") }").await,
            "Invalid value for argument \"name\", expected type \"Loud\": no name: hunter2\\u{a}"
        );
        assert_eq!(
            message("{ secretLoud(name: \"hunter2\") }").await,
            "Invalid value for argument \"name\", expected type \"Loud\": <secret>"
        );
        assert_eq!(
            message("{ secretJsonLoud(name: \"hunter2\") }").await,
            "Failed to parse \"JSON\": <secret>"
        );
    }

    #[tokio::test]
    async fn the_length_of_the_error_has_a_bound() {
        let long = "x".repeat(1_000_000);
        for (query, expected) in [
            (
                "query($a: JSON!) { json(pin: $a) }",
                "Failed to parse \"JSON\": invalid type: string, expected u32".to_string(),
            ),
            (
                "query($a: Pin!) { scalar(pin: $a) }",
                "Invalid value for variable \"a\", expected type \"Pin\": \
                 invalid type: string, expected u32"
                    .to_string(),
            ),
            (
                "query($a: Loud!) { loud(name: $a) }",
                format!(
                    "Invalid value for variable \"a\", expected type \"Loud\": no name: {}\u{2026}",
                    "x".repeat(256 - "no name: ".len())
                ),
            ),
        ] {
            let variables = Variables::from_value(value!({ "a": (long.as_str()) }));
            assert_eq!(
                message(Request::new(query).variables(variables)).await,
                expected
            );
        }
    }
}
