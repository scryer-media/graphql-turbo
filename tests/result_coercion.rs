//! A value that its type has no result for is an error at its field.

use std::num::{NonZeroI64, NonZeroIsize, NonZeroU32, NonZeroU64, NonZeroUsize};

use futures_util::StreamExt;
use graphql_turbo::*;
use serde::{Deserialize, Serialize};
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
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn floats(&self) -> impl futures_util::Stream<Item = Option<f64>> {
        futures_util::stream::iter([Some(1.0), Some(f64::NAN)])
    }
}

const MIN: i64 = i32::MIN as i64;
const MAX: i64 = i32::MAX as i64;

/// A field for each type that is wider than an `Int`.
macro_rules! wide {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(SimpleObject, Clone)]
        struct $name {
            $($field: Option<$ty>,)*
        }

        impl $name {
            /// The number in all of the types that can be it.
            fn all(value: i64) -> Self {
                Self {
                    $($field: <$ty>::try_from(i128::from(value)).ok(),)*
                }
            }
        }
    };
}

wide!(Wide {
    signed: i64,
    unsigned: u64,
    word: u32,
    size: usize,
    offset: isize,
});

#[derive(SimpleObject, Clone)]
struct WideNonZero {
    signed: Option<NonZeroI64>,
    unsigned: Option<NonZeroU64>,
    word: Option<NonZeroU32>,
    size: Option<NonZeroUsize>,
    offset: Option<NonZeroIsize>,
}

impl WideNonZero {
    fn all(value: i64) -> Self {
        Self {
            signed: value.try_into().ok().and_then(NonZeroI64::new),
            unsigned: value.try_into().ok().and_then(NonZeroU64::new),
            word: value.try_into().ok().and_then(NonZeroU32::new),
            size: value.try_into().ok().and_then(NonZeroUsize::new),
            offset: value.try_into().ok().and_then(NonZeroIsize::new),
        }
    }
}

#[derive(SimpleObject)]
struct Row {
    needed: i64,
    items: Option<Vec<i64>>,
    maybe: Vec<Option<u64>>,
}

/// An `Int` of another type.
#[derive(NewType)]
struct Count(u64);

/// A whole number of 64 bits.
#[derive(NewType)]
#[graphql(name = "Long")]
struct Long(i64);

#[derive(Serialize, Deserialize)]
struct Tick(u64);

scalar!(Tick);

struct Mask(u64);

#[Scalar]
impl ScalarType for Mask {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) if number.is_u64() => {
                Ok(Self(number.as_u64().unwrap_or_default()))
            }
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

struct Numbers;

#[Object]
impl Numbers {
    async fn wide(&self, value: Long) -> Wide {
        Wide::all(value.0)
    }

    async fn non_zero(&self, value: Long) -> WideNonZero {
        WideNonZero::all(value.0)
    }

    async fn largest(&self) -> Option<u64> {
        Some(u64::MAX)
    }

    async fn count(&self) -> Option<Count> {
        Some(Count(1 << 31))
    }

    async fn waits(&self) -> Option<i64> {
        tokio::task::yield_now().await;
        Some(MIN - 1)
    }

    async fn list(&self) -> Vec<Option<i64>> {
        vec![Some(MAX), Some(MAX + 1), None, Some(MIN)]
    }

    async fn needed(&self) -> i64 {
        MAX + 1
    }

    async fn row(&self) -> Option<Row> {
        Some(Row {
            needed: MAX + 1,
            items: Some(vec![1, MIN - 1]),
            maybe: vec![Some(1), Some(1 << 31)],
        })
    }

    async fn narrow(&self) -> Vec<i32> {
        vec![i32::MIN, i32::MAX]
    }

    async fn own(&self) -> Vec<Long> {
        vec![Long(i64::MIN), Long(MAX), Long(i64::MAX)]
    }

    async fn tick(&self) -> Tick {
        Tick(u64::MAX)
    }

    async fn ticks(&self) -> Vec<Tick> {
        vec![Tick(u64::MAX)]
    }

    async fn masks(&self) -> Vec<Mask> {
        vec![Mask(u64::MAX)]
    }
}

async fn numbers(query: &str) -> Json {
    let schema = Schema::new(Numbers, EmptyMutation, EmptySubscription).unwrap();
    serde_json::to_value(schema.execute(query).await).unwrap()
}

fn too_wide(column: usize, path: Json) -> Json {
    json!({
        "message": "Int cannot represent a value that does not fit in 32 bits.",
        "locations": [{ "line": 1, "column": column }],
        "path": path,
        "extensions": { "code": "INTERNAL_SERVER_ERROR" },
    })
}

#[tokio::test]
async fn an_int_has_32_bits_in_every_type() {
    let fields = ["signed", "unsigned", "word", "size", "offset"];
    for name in ["wide", "nonZero"] {
        for (value, fits) in [(MAX, true), (MAX + 1, false), (MIN, true), (MIN - 1, false)] {
            for field in fields {
                let there = value > 0 || matches!(field, "signed" | "offset");
                let query = format!("{{ {name}(value: {value}) {{ {field} }} }}");
                let shown = (there && fits).then_some(value);
                let mut expected = json!({ "data": { name: { field: shown } } });
                if there && !fits {
                    let column = query.find(field).unwrap() + 1;
                    expected["errors"] = json!([too_wide(column, json!([name, field]))]);
                }
                assert_eq!(numbers(&query).await, expected, "{query}");
            }
        }
    }
    assert_eq!(
        numbers("{ narrow }").await,
        json!({ "data": { "narrow": [MIN, MAX] } })
    );
}

#[tokio::test]
async fn an_int_that_does_not_fit_is_null_or_goes_to_the_parent() {
    for field in ["largest", "count", "waits"] {
        assert_eq!(
            numbers(&format!("{{ {field} }}")).await,
            json!({ "data": { field: null }, "errors": [too_wide(3, json!([field]))] })
        );
    }
    assert_eq!(
        numbers("{ list }").await,
        json!({
            "data": { "list": [MAX, null, null, MIN] },
            "errors": [too_wide(3, json!(["list", 1]))],
        })
    );
    assert_eq!(
        numbers("{ row { items maybe } }").await,
        json!({
            "data": { "row": { "items": null, "maybe": [1, null] } },
            "errors": [
                too_wide(9, json!(["row", "items", 1])),
                too_wide(15, json!(["row", "maybe", 1])),
            ],
        })
    );
    assert_eq!(
        numbers("{ row { needed } }").await,
        json!({ "data": { "row": null }, "errors": [too_wide(9, json!(["row", "needed"]))] })
    );
    assert_eq!(
        numbers("{ needed }").await,
        json!({ "data": null, "errors": [too_wide(3, json!(["needed"]))] })
    );
}

#[tokio::test]
async fn a_scalar_of_another_name_has_64_bits() {
    assert_eq!(
        numbers("{ own tick ticks masks }").await,
        json!({ "data": {
            "own": [i64::MIN, MAX, i64::MAX],
            "tick": u64::MAX,
            "ticks": [u64::MAX],
            "masks": [u64::MAX],
        } })
    );
}

async fn answer(query: &str) -> Json {
    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    serde_json::to_value(schema.execute(query).await).unwrap()
}

fn error(value: &str, column: usize, path: Json) -> Json {
    json!({
        "message": format!("Float cannot represent the value {value}."),
        "locations": [{ "line": 1, "column": column }],
        "path": path,
        "extensions": { "code": "INTERNAL_SERVER_ERROR" },
    })
}

#[tokio::test]
async fn finite_floats_are_written() {
    assert_eq!(
        answer("{ fine }").await,
        json!({ "data": { "fine": [0.0, -2.5, f64::MAX] } })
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
    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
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
