//! `DataLoader::without_delay` loads once all fields that are there have asked.
#![cfg(all(feature = "dataloader", feature = "tokio"))]

use std::{
    collections::HashMap,
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use graphql_turbo::{
    dataloader::{DataLoader, LoadError, Loader},
    runtime::{Timer, TokioSpawner},
    *,
};

/// Time that never passes.
struct Never;

impl Timer for Never {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(pending())
    }
}

/// Time that has passed.
struct Now;

impl Timer for Now {
    fn delay(&self, delay: Duration) -> BoxFuture<'static, ()> {
        assert_eq!(delay, Duration::ZERO);
        Box::pin(tokio::task::yield_now())
    }
}

#[derive(Clone, Default)]
struct Rows(Arc<Mutex<Vec<usize>>>);

impl Loader<i32> for Rows {
    type Value = i32;
    type Error = ();

    async fn load(&self, keys: &[i32]) -> Result<HashMap<i32, i32>, ()> {
        self.0.lock().unwrap().push(keys.len());
        tokio::task::yield_now().await;
        Ok(keys.iter().map(|key| (*key, key * 10)).collect())
    }
}

struct Row(i32);

#[Object]
impl Row {
    async fn value(&self, ctx: &Context<'_>) -> Option<i32> {
        ctx.data_unchecked::<DataLoader<Rows>>()
            .load_one(self.0)
            .await
            .ok()?
    }

    async fn next(&self, ctx: &Context<'_>) -> Option<Row> {
        let next = ctx
            .data_unchecked::<DataLoader<Rows>>()
            .load_one(self.0 + 1_000_000);
        Some(Row(next.await.ok()??))
    }

    /// Runs another schema, whose fields join those of this one.
    async fn inner(&self, ctx: &Context<'_>) -> Option<i32> {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let loader = ctx.data_unchecked::<Arc<DataLoader<Rows>>>().clone();
        let request = Request::new("{ shared(row: 7) }").data(loader);
        let data = schema.execute(request).await.into_result().ok()?.data;
        (data == value!({ "shared": 70 })).then_some(70)
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self, count: i32) -> Vec<Row> {
        (0..count).map(Row).collect()
    }

    async fn shared(&self, ctx: &Context<'_>, row: i32) -> Option<i32> {
        ctx.data_unchecked::<Arc<DataLoader<Rows>>>()
            .load_one(row)
            .await
            .ok()?
    }
}

fn rows<T: Timer>(timer: T) -> (Rows, DataLoader<Rows>) {
    let rows = Rows::default();
    let loader = DataLoader::new(rows.clone(), TokioSpawner::current(), timer).without_delay();
    (rows, loader)
}

async fn run(query: &str, data: impl std::any::Any + Send + Sync) -> Value {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute(Request::new(query).data(data)).await;
    response.into_result().unwrap().data
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_level_of_objects_is_one_batch() {
    let (batches, loader) = rows(Never);
    run(
        "{ rows(count: 300) { value next { value next { value } } } }",
        loader,
    )
    .await;
    // The values and the next rows of a level are asked for together.
    assert_eq!(*batches.0.lock().unwrap(), [600, 600, 300]);
}

#[tokio::test]
async fn a_full_batch_does_not_wait_for_the_others() {
    let (batches, loader) = rows(Never);
    run("{ rows(count: 250) { value } }", loader.max_batch_size(100)).await;
    assert_eq!(*batches.0.lock().unwrap(), [100, 100, 50]);
}

#[tokio::test]
async fn a_schema_in_a_resolver_shares_the_batch() {
    let (batches, loader) = rows(Never);
    let query = "{ shared(row: 1) rows(count: 2) { inner } }";
    let data = run(query, Arc::new(loader)).await;
    let rows = value!({ "shared": 10, "rows": [{ "inner": 70 }, { "inner": 70 }] });
    assert_eq!(data, rows);
    assert_eq!(*batches.0.lock().unwrap(), [2]);
}

#[tokio::test]
async fn it_is_no_delay_outside_of_a_schema() {
    let (batches, loader) = rows(Now);
    let (one, other) = futures_util::join!(loader.load_one(1), loader.load_one(2));
    assert_eq!((one, other), (Ok(Some(10)), Ok(Some(20))));
    assert_eq!(*batches.0.lock().unwrap(), [2]);
}

/// Refuses all tasks.
struct Refuses;

impl futures_util::task::Spawn for Refuses {
    fn spawn_obj(
        &self,
        _: futures_util::task::FutureObj<'static, ()>,
    ) -> Result<(), futures_util::task::SpawnError> {
        Err(futures_util::task::SpawnError::shutdown())
    }
}

#[tokio::test]
async fn a_task_that_does_not_run_ends_the_load() {
    let loader = DataLoader::new(Rows::default(), Refuses, Never).without_delay();
    assert_eq!(loader.load_one(1).await, Err(LoadError::NotLoaded));
    let data = run("{ rows(count: 2) { value } }", loader).await;
    let rows = value!([{ "value": null }, { "value": null }]);
    assert_eq!(data, value!({ "rows": rows }));
}
