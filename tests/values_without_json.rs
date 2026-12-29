// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What serde cannot write is an error at its field, and never just `null`.

#![cfg(feature = "resolvers")]

use std::{
    collections::{BTreeMap, HashMap},
    error::Error as _,
};

use graphql_turbo::{types::Json, *};
use serde::{Deserialize, Serialize, Serializer, ser::Error as _};
use serde_json::json;

/// Refuses to be written when it is empty.
#[derive(Clone, Deserialize)]
struct Text(String);

impl Serialize for Text {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_empty() {
            return Err(S::Error::custom("a secret"));
        }
        serializer.serialize_str(&self.0)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Own(Text);

scalar!(Own);

#[derive(NewType, Clone)]
#[graphql(name)]
struct Renamed(Own);

fn text(good: bool) -> Text {
    Text(if good { "yes" } else { "" }.to_owned())
}

#[derive(SimpleObject)]
struct Values {
    json: Option<Json<Text>>,
    list: Vec<Option<Json<Text>>>,
    hash: Option<HashMap<String, Text>>,
    tree: Option<BTreeMap<i32, Text>>,
    own: Option<Own>,
    renamed: Option<Renamed>,
    needed: Json<Text>,
}

struct Query;

#[Object]
impl Query {
    async fn held(&self, good: bool) -> Option<Values> {
        Some(Values {
            json: Some(Json(text(good))),
            list: vec![Some(Json(text(true))), Some(Json(text(good)))],
            hash: Some(HashMap::from([("a".to_owned(), text(good))])),
            tree: Some(BTreeMap::from([(1, text(true)), (2, text(good))])),
            own: Some(Own(text(good))),
            renamed: Some(Renamed(Own(text(good)))),
            needed: Json(text(good)),
        })
    }

    async fn json(&self, good: bool) -> Option<Json<Text>> {
        Some(Json(text(good)))
    }

    async fn hash(&self, good: bool) -> Option<HashMap<String, Text>> {
        Some(HashMap::from([("a".to_owned(), text(good))]))
    }

    async fn own(&self, good: bool) -> Option<Own> {
        tokio::task::yield_now().await;
        Some(Own(text(good)))
    }

    async fn renamed(&self, good: bool) -> Option<Renamed> {
        Some(Renamed(Own(text(good))))
    }

    /// JSON has no lists as keys.
    async fn keys(&self) -> Option<Json<HashMap<Vec<i32>, i32>>> {
        Some(Json(HashMap::from([(vec![1], 1)])))
    }

    async fn needed(&self) -> Json<Text> {
        Json(text(false))
    }
}

async fn answer(query: &str) -> serde_json::Value {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    serde_json::to_value(schema.execute(query).await).unwrap()
}

fn error(scalar: &str, column: usize, path: serde_json::Value) -> serde_json::Value {
    json!({
        "message": format!("{scalar} cannot represent the value."),
        "locations": [{ "line": 1, "column": column }],
        "path": path,
        "extensions": { "code": "INTERNAL_SERVER_ERROR" },
    })
}

#[tokio::test]
async fn of_a_field() {
    for (field, scalar, good) in [
        ("json", "JSON", json!("yes")),
        ("hash", "JSONObject", json!({ "a": "yes" })),
        ("own", "Own", json!("yes")),
        ("renamed", "Renamed", json!("yes")),
    ] {
        assert_eq!(
            answer(&format!("{{ {field}(good: true) }}")).await,
            json!({ "data": { field: good } })
        );
        assert_eq!(
            answer(&format!("{{ {field}(good: false) }}")).await,
            json!({ "data": { field: null }, "errors": [error(scalar, 3, json!([field]))] })
        );
    }
    assert_eq!(
        answer("{ keys }").await,
        json!({ "data": { "keys": null }, "errors": [error("JSON", 3, json!(["keys"]))] })
    );
    assert_eq!(
        answer("{ needed }").await,
        json!({ "data": null, "errors": [error("JSON", 3, json!(["needed"]))] })
    );
}

#[tokio::test]
async fn in_an_object() {
    for (field, scalar, good) in [
        ("json", "JSON", json!("yes")),
        ("hash", "JSONObject", json!({ "a": "yes" })),
        ("tree", "JSONObject", json!({ "1": "yes", "2": "yes" })),
        ("own", "Own", json!("yes")),
        ("renamed", "Renamed", json!("yes")),
    ] {
        assert_eq!(
            answer(&format!("{{ held(good: true) {{ {field} }} }}")).await,
            json!({ "data": { "held": { field: good } } })
        );
        assert_eq!(
            answer(&format!("{{ held(good: false) {{ {field} }} }}")).await,
            json!({
                "data": { "held": { field: null } },
                "errors": [error(scalar, 23, json!(["held", field]))],
            })
        );
    }
    assert_eq!(
        answer("{ held(good: false) { list } }").await,
        json!({
            "data": { "held": { "list": ["yes", null] } },
            "errors": [error("JSON", 23, json!(["held", "list", 1]))],
        })
    );
    assert_eq!(
        answer("{ held(good: false) { needed } }").await,
        json!({
            "data": { "held": null },
            "errors": [error("JSON", 23, json!(["held", "needed"]))],
        })
    );
}

#[tokio::test]
async fn why_is_in_the_source_only() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ needed }").await;
    let source = response.errors[0].source::<SerializerError>().unwrap();
    assert_eq!(source.to_string(), "a secret");
    assert!(source.source().is_none());
}

/// A number that JSON has no text for, in every place where one can be.
#[tokio::test]
async fn numbers_that_are_not_finite() {
    #[derive(Clone, Copy, Serialize, Deserialize)]
    struct Point {
        x: f64,
    }

    scalar!(Point);

    #[derive(Clone, Copy, Serialize, Deserialize)]
    struct Bare(f32);

    scalar!(Bare);

    #[derive(NewType, Clone, Copy)]
    #[graphql(name)]
    struct Degrees(f64);

    #[derive(NewType, Clone, Copy)]
    #[graphql(name)]
    struct Celsius(Degrees);

    #[derive(NewType, Clone, Copy)]
    #[graphql(name)]
    struct Spot(Point);

    #[derive(NewType, Clone, Copy)]
    struct Same(Celsius);

    #[derive(SimpleObject)]
    struct Values {
        json: Option<Json<Vec<f64>>>,
        hash: Option<HashMap<String, f64>>,
        tree: Option<BTreeMap<i32, f32>>,
        point: Option<Point>,
        bare: Option<Bare>,
        degrees: Option<Degrees>,
        celsius: Option<Celsius>,
        same: Option<Same>,
        spot: Option<Spot>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn held(&self, good: bool) -> Values {
            let x = if good { 1.5 } else { f64::NAN };
            let bare = if good { 1.5 } else { f32::NAN };
            Values {
                json: Some(Json(vec![1.5, x])),
                hash: Some(HashMap::from([("a".to_owned(), x)])),
                tree: Some(BTreeMap::from([(1, 1.5), (2, bare)])),
                point: Some(Point { x }),
                bare: Some(Bare(bare)),
                degrees: Some(Degrees(x)),
                celsius: Some(Celsius(Degrees(x))),
                same: Some(Same(Celsius(Degrees(x)))),
                spot: Some(Spot(Point { x })),
            }
        }

        async fn celsius(&self) -> Option<Celsius> {
            Some(Celsius(Degrees(f64::NAN)))
        }

        async fn same(&self) -> Option<Same> {
            Some(Same(Celsius(Degrees(f64::NAN))))
        }

        async fn spot(&self) -> Option<Spot> {
            tokio::task::yield_now().await;
            Some(Spot(Point { x: f64::NAN }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let answer = async |query: &str| serde_json::to_value(schema.execute(query).await).unwrap();
    for (field, message, good) in [
        (
            "json",
            "JSON cannot represent the value.",
            json!([1.5, 1.5]),
        ),
        (
            "hash",
            "JSONObject cannot represent the value.",
            json!({ "a": 1.5 }),
        ),
        (
            "tree",
            "JSONObject cannot represent the value.",
            json!({ "1": 1.5, "2": 1.5 }),
        ),
        (
            "point",
            "Point cannot represent the value.",
            json!({ "x": 1.5 }),
        ),
        ("bare", "Bare cannot represent the value.", json!(1.5)),
        (
            "degrees",
            "Degrees cannot represent the value NaN.",
            json!(1.5),
        ),
        (
            "celsius",
            "Celsius cannot represent the value NaN.",
            json!(1.5),
        ),
        (
            "same",
            "Celsius cannot represent the value NaN.",
            json!(1.5),
        ),
        (
            "spot",
            "Spot cannot represent the value.",
            json!({ "x": 1.5 }),
        ),
    ] {
        assert_eq!(
            answer(&format!("{{ held(good: true) {{ {field} }} }}")).await,
            json!({ "data": { "held": { field: good } } })
        );
        let mut expected = error("", 23, json!(["held", field]));
        expected["message"] = json!(message);
        assert_eq!(
            answer(&format!("{{ held(good: false) {{ {field} }} }}")).await,
            json!({ "data": { "held": { field: null } }, "errors": [expected] })
        );
        if ["celsius", "same", "spot"].contains(&field) {
            let mut expected = error("", 3, json!([field]));
            expected["message"] = json!(message);
            assert_eq!(
                answer(&format!("{{ {field} }}")).await,
                json!({ "data": { field: null }, "errors": [expected] })
            );
        }
    }
}

/// A default that has no value is an error of the schema, and not `null`.
#[test]
fn defaults() {
    struct Number;

    #[Object]
    impl Number {
        async fn value(&self, #[graphql(default_with = "Some(f64::NAN)")] by: Option<f64>) -> bool {
            by.is_some()
        }
    }

    #[derive(InputObject)]
    struct By {
        #[graphql(default_with = "vec![Some(1.0), Some(f32::INFINITY)]")]
        list: Vec<Option<f32>>,
    }

    struct List;

    #[Object]
    impl List {
        async fn value(&self, by: By) -> usize {
            by.list.len()
        }
    }

    #[derive(InputObject)]
    struct Texts {
        first: Json<Text>,
        second: Option<i32>,
    }

    struct Whole;

    #[Object]
    impl Whole {
        async fn value(
            &self,
            #[graphql(default_with = "Texts { first: Json(text(false)), second: None }")] by: Texts,
        ) -> bool {
            by.second.is_some() || by.first.0.0.is_empty()
        }
    }

    let refused = |at: &str, message: &str| {
        Some(SchemaError::InvalidDefault {
            at: at.to_owned(),
            value: format!("({message})"),
        })
    };
    assert_eq!(
        Schema::new(Number, EmptyMutation, EmptySubscription).err(),
        refused("Number.value(by:)", "Float cannot represent the value NaN.")
    );
    assert_eq!(
        Schema::new(List, EmptyMutation, EmptySubscription).err(),
        refused("By.list", "Float cannot represent the value inf.")
    );
    assert_eq!(
        Schema::new(Whole, EmptyMutation, EmptySubscription).err(),
        refused("Whole.value(by:)", "JSON cannot represent the value.")
    );
}

/// The default of a JSON argument is that JSON, and not a string with it inside.
#[tokio::test]
async fn a_default_that_is_json() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(
            &self,
            #[graphql(default_with = "Json(vec![1, 2])")] by: Json<Vec<i32>>,
        ) -> i32 {
            by.iter().sum()
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert!(sdl.contains("value(by: JSON! = [1, 2]): Int!"), "{sdl}");
    let response = schema.execute("{ value }").await;
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        json!({ "data": { "value": 3 } })
    );
}

/// Not even JSON can be `null` where its type does not allow it.
#[test]
fn a_default_that_is_json_null() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, #[graphql(default)] by: Json<Option<i32>>) -> bool {
            by.is_none()
        }
    }

    assert_eq!(
        Schema::new(Query, EmptyMutation, EmptySubscription).err(),
        Some(SchemaError::InvalidDefault {
            at: "Query.value(by:)".to_owned(),
            value: "null".to_owned(),
        })
    );
}

/// An argument of a directive that has no value is an error of the schema too.
#[test]
fn arguments_of_a_directive() {
    #[TypeDirective(location = "FieldDefinition")]
    fn weight(by: f64, note: Option<i32>) {}

    struct Query;

    #[Object]
    impl Query {
        #[graphql(directive = weight::apply(f64::NAN, None))]
        async fn value(&self) -> i32 {
            1
        }
    }

    let err = Schema::new(Query, EmptyMutation, EmptySubscription)
        .err()
        .unwrap();
    assert_eq!(
        err,
        SchemaError::InvalidDirectiveArgument {
            at: "@weight(by:)".to_owned(),
            message: "Float cannot represent the value NaN.".to_owned(),
        }
    );
    assert_eq!(
        err.to_string(),
        "\"@weight(by:)\" has no value: Float cannot represent the value NaN."
    );
}

/// Has a `null` in place of a value.
struct Nothing;

#[Scalar]
impl ScalarType for Nothing {
    fn parse(_value: Value) -> InputValueResult<Self> {
        Ok(Self)
    }

    fn to_value(&self) -> Value {
        Value::Null
    }
}

#[derive(SimpleObject)]
struct Nulls {
    kept: Json<Option<i32>>,
    allowed: Option<Json<Option<i32>>>,
}

struct NullQuery;

#[Object]
impl NullQuery {
    async fn json(&self) -> Json<Option<i32>> {
        Json(None)
    }

    async fn waits(&self) -> Json<Option<i32>> {
        tokio::task::yield_now().await;
        Json(None)
    }

    fn at_once(&self) -> Json<Option<i32>> {
        Json(None)
    }

    #[cfg(feature = "serde_json")]
    async fn serde(&self) -> serde_json::Value {
        serde_json::Value::Null
    }

    async fn own(&self) -> Nothing {
        Nothing
    }

    async fn any(&self) -> Result<Json<Value>> {
        Ok(Json(Value::Null))
    }

    async fn allowed(&self) -> Option<Json<Option<i32>>> {
        Some(Json(None))
    }

    async fn allowed_own(&self) -> Option<Nothing> {
        tokio::task::yield_now().await;
        Some(Nothing)
    }

    #[cfg(feature = "serde_json")]
    async fn allowed_serde(&self) -> Option<serde_json::Value> {
        Some(serde_json::Value::Null)
    }

    async fn inside(&self) -> Json<Vec<Option<i32>>> {
        Json(vec![None])
    }

    async fn list(&self) -> Option<Vec<Json<Option<i32>>>> {
        Some(vec![Json(Some(1)), Json(None)])
    }

    async fn list_allowed(&self) -> Vec<Option<Json<Option<i32>>>> {
        vec![Some(Json(Some(1))), Some(Json(None)), None]
    }

    async fn held(&self) -> Option<Nulls> {
        Some(Nulls {
            kept: Json(None),
            allowed: Some(Json(None)),
        })
    }
}

/// Wants to know of every field.
struct Hooks;

impl extensions::ExtensionFactory for Hooks {
    fn create(&self) -> std::sync::Arc<dyn extensions::Extension> {
        std::sync::Arc::new(Self)
    }
}

impl extensions::Extension for Hooks {
    fn resolve<'a>(
        &'a self,
        ctx: &'a extensions::ExtensionContext<'_>,
        info: extensions::ResolveInfo<'a>,
        next: extensions::NextResolve<'a>,
    ) -> extensions::BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(next.run(ctx, info))
    }
}

/// JSON has a `null`, which is none for a field whose type does not have one.
#[tokio::test]
async fn null_where_the_type_has_none() {
    let build = || Schema::build(NullQuery, EmptyMutation, EmptySubscription);
    for schema in [
        build().finish().unwrap(),
        build().extension(Hooks).finish().unwrap(),
    ] {
        let run = async |query: &str| serde_json::to_value(schema.execute(query).await).unwrap();
        let error = |column: usize, path: serde_json::Value| {
            json!([{
                "message": "A value that is not nullable is null.",
                "locations": [{ "line": 1, "column": column }],
                "path": path,
                "extensions": { "code": "INTERNAL_SERVER_ERROR" },
            }])
        };
        let mut fields = vec!["json", "waits", "atOnce", "own", "any"];
        if cfg!(feature = "serde_json") {
            fields.push("serde");
        }
        for field in fields {
            assert_eq!(
                run(&format!("{{ {field} }}")).await,
                json!({ "data": null, "errors": error(3, json!([field])) }),
            );
        }
        let mut fields = vec!["allowed", "allowedOwn"];
        if cfg!(feature = "serde_json") {
            fields.push("allowedSerde");
        }
        for field in fields {
            assert_eq!(
                run(&format!("{{ {field} }}")).await,
                json!({ "data": { field: null } })
            );
        }
        assert_eq!(
            run("{ inside listAllowed }").await,
            json!({ "data": { "inside": [null], "listAllowed": [1, null, null] } })
        );
        assert_eq!(
            run("{ list }").await,
            json!({ "data": { "list": null }, "errors": error(3, json!(["list", 1])) })
        );
        assert_eq!(
            run("{ held { allowed } }").await,
            json!({ "data": { "held": { "allowed": null } } })
        );
        assert_eq!(
            run("{ held { allowed kept } }").await,
            json!({ "data": { "held": null }, "errors": error(18, json!(["held", "kept"])) })
        );
    }
}
