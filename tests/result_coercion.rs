//! A value that its type has no result for is an error at its field.

use std::num::NonZeroU64;

use futures_util::StreamExt;
use graphql_turbo::*;
use serde_json::{Value as Json, json};

#[derive(SimpleObject, Clone)]
struct Point {
    x: f64,
    y: Option<f64>,
    many: Vec<Option<f32>>,
}

/// What a sensor measured.
#[derive(NewType)]
struct Degrees(f64);

struct Query;

#[Object]
impl Query {
    async fn point(&self) -> Option<Point> {
        Some(Point {
            x: 1.5,
            y: Some(f64::NEG_INFINITY),
            many: vec![Some(1.0), Some(f32::NAN), None],
        })
    }

    async fn bad_point(&self) -> Option<Point> {
        Some(Point {
            x: f64::NAN,
            y: None,
            many: vec![],
        })
    }

    async fn maybe(&self) -> Option<f32> {
        Some(f32::INFINITY)
    }

    async fn waits(&self) -> Option<f64> {
        tokio::task::yield_now().await;
        Some(f64::NAN)
    }

    async fn needed(&self) -> f64 {
        f64::INFINITY
    }

    async fn degrees(&self) -> Option<Degrees> {
        Some(Degrees(f64::NAN))
    }

    async fn fine(&self) -> Vec<f64> {
        vec![0.0, -2.5, f64::MAX]
    }

    async fn widths(&self) -> Vec<NonZeroU64> {
        NonZeroU64::new(u64::MAX).into_iter().collect()
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn floats(&self) -> impl futures_util::Stream<Item = Option<f64>> {
        futures_util::stream::iter([Some(1.0), Some(f64::NAN)])
    }
}

async fn answer(query: &str) -> Json {
    let schema = Schema::new(Query, EmptyMutation, Subscription);
    serde_json::to_value(schema.execute(query).await).unwrap()
}

fn error(value: &str, column: usize, path: Json) -> Json {
    json!({
        "message": format!("Float cannot represent the value {value}."),
        "locations": [{ "line": 1, "column": column }],
        "path": path,
    })
}

#[tokio::test]
async fn finite_floats_are_written() {
    assert_eq!(
        answer("{ fine widths }").await,
        json!({ "data": { "fine": [0.0, -2.5, f64::MAX], "widths": [u64::MAX] } })
    );
}

#[tokio::test]
async fn others_are_null_where_that_is_allowed() {
    assert_eq!(
        answer("{ maybe }").await,
        json!({ "data": { "maybe": null }, "errors": [error("inf", 3, json!(["maybe"]))] })
    );
    assert_eq!(
        answer("{ waits }").await,
        json!({ "data": { "waits": null }, "errors": [error("NaN", 3, json!(["waits"]))] })
    );
    assert_eq!(
        answer("{ degrees }").await,
        json!({ "data": { "degrees": null }, "errors": [error("NaN", 3, json!(["degrees"]))] })
    );
    assert_eq!(
        answer("{ point { x y } }").await,
        json!({
            "data": { "point": { "x": 1.5, "y": null } },
            "errors": [error("-inf", 13, json!(["point", "y"]))],
        })
    );
    assert_eq!(
        answer("{ point { many } }").await,
        json!({
            "data": { "point": { "many": [1.0, null, null] } },
            "errors": [error("NaN", 11, json!(["point", "many", 1]))],
        })
    );
}

#[tokio::test]
async fn others_go_to_the_parent_where_it_is_not() {
    assert_eq!(
        answer("{ badPoint { x } }").await,
        json!({
            "data": { "badPoint": null },
            "errors": [error("NaN", 14, json!(["badPoint", "x"]))],
        })
    );
    assert_eq!(
        answer("{ needed }").await,
        json!({ "data": null, "errors": [error("inf", 3, json!(["needed"]))] })
    );
}

#[tokio::test]
async fn in_a_subscription() {
    let schema = Schema::new(Query, EmptyMutation, Subscription);
    let answers: Vec<_> = schema
        .execute_stream("subscription { floats }")
        .map(|response| serde_json::to_value(response).unwrap())
        .collect()
        .await;
    assert_eq!(
        answers,
        [
            json!({ "data": { "floats": 1.0 } }),
            json!({
                "data": { "floats": null },
                "errors": [error("NaN", 16, json!(["floats"]))],
            }),
        ]
    );
}
