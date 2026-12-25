//! What serde cannot write is an error at its field, and never just `null`.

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
        ("renamed", "Own", json!("yes")),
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
        ("renamed", "Own", json!("yes")),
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
