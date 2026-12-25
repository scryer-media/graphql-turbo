//! An error in a field, or in an item of a list, makes `null` the nearest place
//! around it that may be `null`, and nothing else.

use std::sync::Arc;

use futures_util::{StreamExt, future::BoxFuture, stream};
use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    *,
};
use serde_json::{Value as Json, json};

struct Refuse;

impl Guard for Refuse {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        Err("refused".into())
    }
}

fn bad<T>() -> Result<T> {
    Err("bad".into())
}

#[derive(SimpleObject, Clone)]
#[graphql(complex)]
struct Row {
    id: i32,
    #[graphql(guard = "Refuse")]
    secret: Option<i32>,
}

#[ComplexObject]
impl Row {
    async fn quick(&self) -> Result<Option<i32>> {
        if self.id == 2 {
            bad()
        } else {
            Ok(Some(self.id))
        }
    }

    async fn waits(&self) -> Result<Option<i32>> {
        tokio::task::yield_now().await;
        if self.id == 2 {
            bad()
        } else {
            Ok(Some(self.id))
        }
    }

    #[graphql(batch)]
    async fn together(rows: &[&Self]) -> Result<Vec<Option<i32>>> {
        if rows.len() > 5 { Ok(vec![]) } else { bad() }
    }

    #[graphql(batch)]
    async fn each(rows: &[&Self]) -> Vec<Result<Option<i32>>> {
        rows.iter()
            .map(|row| if row.id == 2 { bad() } else { Ok(Some(row.id)) })
            .collect()
    }

    async fn strict(&self) -> Result<i32> {
        if self.id == 2 { bad() } else { Ok(self.id) }
    }
}

struct Query;

fn rows() -> impl Iterator<Item = Row> {
    (1..=3).map(|id| Row { id, secret: None })
}

#[Object]
impl Query {
    async fn now(&self) -> Result<Option<i32>> {
        bad()
    }

    fn plain(&self) -> Result<Option<i32>> {
        bad()
    }

    async fn late(&self) -> Result<Option<i32>> {
        tokio::task::yield_now().await;
        bad()
    }

    async fn object(&self) -> Result<Option<Row>> {
        bad()
    }

    async fn argument(&self, #[graphql(validator(maximum = 3))] n: i32) -> Option<i32> {
        Some(n)
    }

    #[graphql(guard = "Refuse")]
    async fn guarded(&self) -> Result<Option<i32>> {
        Ok(Some(1))
    }

    async fn list(&self) -> Result<Option<Vec<i32>>> {
        bad()
    }

    async fn strict_items(&self) -> Option<Vec<Result<i32>>> {
        Some(vec![Ok(1), bad(), Ok(3)])
    }

    async fn items(&self) -> Vec<Option<Result<i32>>> {
        vec![Some(Ok(1)), Some(bad()), None, Some(Ok(4))]
    }

    async fn result_items(&self) -> Vec<Result<Option<i32>>> {
        vec![Ok(Some(1)), bad(), Ok(None)]
    }

    async fn nested(&self) -> Vec<Option<Vec<Result<i32>>>> {
        vec![Some(vec![Ok(1)]), Some(vec![Ok(2), bad()])]
    }

    async fn rows(&self) -> Vec<Row> {
        rows().collect()
    }

    async fn maybe_rows(&self) -> Vec<Option<Row>> {
        rows().map(Some).collect()
    }

    async fn one(&self) -> Option<Row> {
        rows().nth(1)
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn numbers(&self) -> impl stream::Stream<Item = Result<Option<i32>>> {
        stream::iter([Ok(Some(1)), bad(), Ok(Some(3))])
    }

    async fn strict(&self) -> impl stream::Stream<Item = Result<i32>> {
        stream::iter([bad(), Ok(3)])
    }
}

/// Sees every field resolve, which is then done another way.
struct Watch;

impl ExtensionFactory for Watch {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Watch {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(next.run(ctx, info))
    }
}

async fn run(query: &str) -> Json {
    let schema = Schema::new(Query, EmptyMutation, Subscription);
    let answer = serde_json::to_value(schema.execute(query).await).unwrap();
    let watched = Schema::build(Query, EmptyMutation, Subscription)
        .extension(Watch)
        .finish();
    let mut other = serde_json::to_value(watched.execute(query).await).unwrap();
    if let Some(errors) = other["errors"].as_array_mut() {
        errors.sort_by_key(|error| error["path"].to_string());
    }
    assert_eq!(answer, other, "{query}");
    answer
}

fn error(message: &str, column: usize, path: Json) -> Json {
    json!({ "message": message, "locations": [{ "line": 1, "column": column }], "path": path })
}

#[tokio::test]
async fn a_field_that_may_be_null() {
    for name in ["now", "plain", "late", "list"] {
        assert_eq!(
            run(&format!("{{ {name} __typename }}")).await,
            json!({
                "data": { name: null, "__typename": "Query" },
                "errors": [error("bad", 3, json!([name]))],
            }),
        );
    }
    assert_eq!(
        run("{ __typename object { id } }").await,
        json!({
            "data": { "__typename": "Query", "object": null },
            "errors": [error("bad", 14, json!(["object"]))],
        }),
    );
    assert_eq!(
        run("{ guarded __typename }").await,
        json!({
            "data": { "guarded": null, "__typename": "Query" },
            "errors": [error("refused", 3, json!(["guarded"]))],
        }),
    );
}

#[tokio::test]
async fn an_argument_that_is_refused() {
    let answer = run("{ argument(n: 7) __typename }").await;
    assert_eq!(
        answer["data"],
        json!({ "argument": null, "__typename": "Query" })
    );
    assert_eq!(answer["errors"].as_array().unwrap().len(), 1);
    assert_eq!(answer["errors"][0]["path"], json!(["argument"]));
    assert_eq!(
        answer["errors"][0]["locations"],
        json!([{ "line": 1, "column": 15 }])
    );
}

#[tokio::test]
async fn items_of_lists() {
    assert_eq!(
        run("{ __typename strictItems }").await,
        json!({
            "data": { "__typename": "Query", "strictItems": null },
            "errors": [error("bad", 14, json!(["strictItems", 1]))],
        }),
    );
    assert_eq!(
        run("{ items }").await,
        json!({
            "data": { "items": [1, null, null, 4] },
            "errors": [error("bad", 3, json!(["items", 1]))],
        }),
    );
    assert_eq!(
        run("{ resultItems }").await,
        json!({
            "data": { "resultItems": [1, null, null] },
            "errors": [error("bad", 3, json!(["resultItems", 1]))],
        }),
    );
    assert_eq!(
        run("{ nested }").await,
        json!({
            "data": { "nested": [[1], null] },
            "errors": [error("bad", 3, json!(["nested", 1, 1]))],
        }),
    );
}

#[tokio::test]
async fn fields_of_rows() {
    for name in ["quick", "waits", "each"] {
        assert_eq!(
            run(&format!("{{ rows {{ id {name} }} }}")).await,
            json!({
                "data": { "rows": [
                    { "id": 1, name: 1 }, { "id": 2, name: null }, { "id": 3, name: 3 },
                ] },
                "errors": [error("bad", 13, json!(["rows", 1, name]))],
            }),
        );
    }
    for (name, message) in [("together", "bad"), ("secret", "refused")] {
        assert_eq!(
            run(&format!("{{ rows {{ id {name} }} }}")).await,
            json!({
                "data": { "rows": [
                    { "id": 1, name: null }, { "id": 2, name: null }, { "id": 3, name: null },
                ] },
                "errors": [
                    error(message, 13, json!(["rows", 0, name])),
                    error(message, 13, json!(["rows", 1, name])),
                    error(message, 13, json!(["rows", 2, name])),
                ],
            }),
        );
    }
}

#[tokio::test]
async fn an_error_goes_up_to_the_nearest_place() {
    assert_eq!(
        run("{ maybeRows { id strict } }").await,
        json!({
            "data": { "maybeRows": [{ "id": 1, "strict": 1 }, null, { "id": 3, "strict": 3 }] },
            "errors": [error("bad", 18, json!(["maybeRows", 1, "strict"]))],
        }),
    );
    assert_eq!(
        run("{ __typename one { strict } }").await,
        json!({
            "data": { "__typename": "Query", "one": null },
            "errors": [error("bad", 20, json!(["one", "strict"]))],
        }),
    );
    // There is no such place.
    assert_eq!(
        run("{ __typename rows { strict } }").await,
        json!({
            "data": null,
            "errors": [error("bad", 21, json!(["rows", 1, "strict"]))],
        }),
    );
}

#[tokio::test]
async fn messages_of_a_subscription() {
    let schema = Schema::new(Query, EmptyMutation, Subscription);
    let run = async |query: &str| -> Vec<Json> {
        schema
            .execute_stream(query)
            .map(|answer| serde_json::to_value(answer).unwrap())
            .collect()
            .await
    };
    assert_eq!(
        run("subscription { numbers }").await,
        [
            json!({ "data": { "numbers": 1 } }),
            json!({
                "data": { "numbers": null },
                "errors": [error("bad", 16, json!(["numbers"]))],
            }),
            json!({ "data": { "numbers": 3 } }),
        ],
    );
    assert_eq!(
        run("subscription { strict }").await,
        [
            json!({ "data": null, "errors": [error("bad", 16, json!(["strict"]))] }),
            json!({ "data": { "strict": 3 } }),
        ],
    );
}
