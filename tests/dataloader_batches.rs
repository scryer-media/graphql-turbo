// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! In a request, a `DataLoader` loads once all fields that are there have asked.
#![cfg(all(feature = "dataloader", feature = "tokio"))]

use std::{
    future::{pending, poll_fn},
    pin::pin,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    task::{Poll, Wake},
    thread::{self, ThreadId},
    time::Duration,
};

use futures_util::future::BoxFuture;
use graphql_turbo::{
    dataloader::{DataLoader, LoadError, Loader},
    runtime::{Timer, TokioSpawner, TokioTimer},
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

    async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, ()> {
        self.0.lock().unwrap().push(keys.len());
        tokio::task::yield_now().await;
        Ok(keys.iter().map(|key| Some(key * 10)).collect())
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

    /// Row 100 is polled a second time while the rows before it still wait, and does not
    /// return from that before the answer of the load is there.
    async fn gate(&self, ctx: &Context<'_>) -> bool {
        if self.0 == 100 {
            tokio::task::yield_now().await;
            ctx.data_unchecked::<Arc<Turn>>().wait_for_the_load();
        }
        true
    }

    /// Waits for something else first.
    async fn late(&self, ctx: &Context<'_>, ms: u64) -> Option<i32> {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        self.value(ctx).await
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

/// A request that goes on in another place than it began in.
type Moved = Arc<Mutex<Option<BoxFuture<'static, Response>>>>;

struct Query;

#[Object]
impl Query {
    /// Polls another request once.
    async fn begin(&self, ctx: &Context<'_>) -> bool {
        let moved = ctx.data_unchecked::<Moved>();
        poll_fn(|cx| {
            let mut moved = moved.lock().unwrap();
            Poll::Ready(moved.as_mut().unwrap().as_mut().poll(cx).is_pending())
        })
        .await
    }

    /// Runs another request to its end.
    async fn finish(&self, ctx: &Context<'_>) -> bool {
        let moved = ctx.data_unchecked::<Moved>().lock().unwrap().take();
        moved.unwrap().await.is_ok()
    }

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
    let loader = DataLoader::new(rows.clone(), TokioSpawner::current(), timer);
    (rows, loader)
}

async fn run(query: &str, data: impl std::any::Any + Send + Sync) -> Value {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute(Request::new(query).data(data)).await;
    response.into_result().unwrap().data
}

/// Lets the thread of a load and that of the request go on in one order, whatever else
/// the machine does.
struct Turn {
    request: ThreadId,
    /// Whether a load goes on only when the request was polled after each of its wakes.
    in_step: bool,
    state: Mutex<TurnState>,
    changed: Condvar,
}

#[derive(Default)]
struct TurnState {
    woken: bool,
    polling: bool,
    polls: usize,
    loads_ended: usize,
    done: bool,
}

impl Turn {
    fn new(in_step: bool) -> Arc<Self> {
        Arc::new(Self {
            request: thread::current().id(),
            in_step,
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    }

    /// Waits until this is so. The time only ends a test that would hang.
    fn wait_until<'a>(
        &self,
        state: MutexGuard<'a, TurnState>,
        is_so: impl Fn(&TurnState) -> bool,
    ) -> MutexGuard<'a, TurnState> {
        let limit = Duration::from_secs(120);
        let waited = self
            .changed
            .wait_timeout_while(state, limit, |state| !is_so(state));
        let (state, waited) = waited.unwrap();
        assert!(!waited.timed_out());
        state
    }

    fn wait_for_the_load(&self) {
        drop(self.wait_until(self.state.lock().unwrap(), |state| state.loads_ended > 0));
    }

    /// Polls the request on this thread whenever it is woken, and its loads each on a
    /// thread of its own.
    fn run(self: &Arc<Self>, request: impl Future<Output = BatchResponse>) {
        let mut request = pin!(request);
        let waker = self.clone().into();
        let mut cx = std::task::Context::from_waker(&waker);
        loop {
            self.state.lock().unwrap().polling = true;
            let polled = request.as_mut().poll(&mut cx);
            let mut state = self.state.lock().unwrap();
            state.polling = false;
            state.polls += 1;
            state.done = polled.is_ready();
            self.changed.notify_all();
            if let Poll::Ready(response) = polled {
                assert!(response.is_ok());
                return;
            }
            self.wait_until(state, |state| state.woken).woken = false;
        }
    }
}

impl Wake for Turn {
    fn wake(self: Arc<Self>) {
        let mut state = self.state.lock().unwrap();
        state.woken = true;
        let is_load = thread::current().id() != self.request;
        self.changed.notify_all();
        if is_load && self.in_step {
            // One poll that starts after this.
            let polls = state.polls + 1 + usize::from(state.polling);
            drop(self.wait_until(state, |state| state.polls >= polls || state.done));
        }
    }
}

/// Runs each task on a thread of its own.
struct Threads(Arc<Turn>);

impl futures_util::task::Spawn for Threads {
    fn spawn_obj(
        &self,
        task: futures_util::task::FutureObj<'static, ()>,
    ) -> Result<(), futures_util::task::SpawnError> {
        let turn = self.0.clone();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.unwrap().block_on(task);
            turn.state.lock().unwrap().loads_ended += 1;
            turn.changed.notify_all();
        });
        Ok(())
    }
}

/// The sizes of the batches of a query.
fn batches_of(query: &str, in_step: bool) -> Vec<usize> {
    batches_of_all(&[query], in_step)
}

/// The same for the queries of a batch request.
fn batches_of_all(queries: &[&str], in_step: bool) -> Vec<usize> {
    let turn = Turn::new(in_step);
    let batches = Rows::default();
    let loader = DataLoader::new(batches.clone(), Threads(turn.clone()), Never);
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(loader)
        .data(turn.clone())
        .finish()
        .unwrap();
    let requests = queries.iter().copied().map(Request::new).collect();
    turn.run(schema.execute_batch(BatchRequest::Batch(requests)));
    let batches = batches.0.lock().unwrap();
    batches.clone()
}

/// The request goes on as soon as the first of those that wait for a load is woken, and
/// is polled again after each of the others.
#[test]
fn each_level_of_objects_is_one_batch() {
    let query = "{ rows(count: 300) { value next { value next { value } } } }";
    // The values and the next rows of a level are asked for together.
    assert_eq!(batches_of(query, true), [600, 600, 300]);
}

/// The load ends when a part of the rows have been polled.
#[test]
fn a_load_that_ends_during_a_poll_does_not_split_a_level() {
    let query = "{ rows(count: 300) { next { value } gate } }";
    assert_eq!(batches_of(query, false), [300, 300]);
    // Nor one of a batch request, whose requests ask for the same rows and one more.
    let next = "{ rows(count: 301) { next { value } } }";
    assert_eq!(batches_of_all(&[next, query, next], false), [301, 301]);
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

/// Neither side loses the end of a load when a request leaves a resolver of another one
/// or goes into one.
#[tokio::test]
async fn a_request_may_go_on_in_another_place() {
    let query = "{ rows(count: 300) { next { value } } }";
    for begins_in_a_resolver in [true, false] {
        let (batches, loader) = rows(Never);
        let request = Request::new(query).data(loader);
        let request = async move {
            let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
            schema.execute(request).await
        };
        let moved: Moved = Arc::new(Mutex::new(Some(Box::pin(request))));
        let both = async {
            if begins_in_a_resolver {
                assert_eq!(
                    run("{ begin }", moved.clone()).await,
                    value!({ "begin": true })
                );
                let rest = moved.lock().unwrap().take();
                assert!(rest.unwrap().await.is_ok());
            } else {
                let mut moved = moved.lock().unwrap().take().unwrap();
                assert!(futures_util::poll!(&mut moved).is_pending());
                let moved: Moved = Arc::new(Mutex::new(Some(moved)));
                assert_eq!(run("{ finish }", moved).await, value!({ "finish": true }));
            }
        };
        // The time only ends a test that would hang.
        let limit = Duration::from_secs(120);
        tokio::time::timeout(limit, both).await.unwrap();
        assert_eq!(*batches.0.lock().unwrap(), [300, 300]);
    }
}

#[tokio::test]
async fn the_requests_of_a_batch_share_the_batch() {
    let (batches, loader) = rows(Never);
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(loader)
        .finish()
        .unwrap();
    let requests = || [1, 2, 3].map(|count| format!("{{ rows(count: {count}) {{ value }} }}"));
    let batch = || BatchRequest::Batch(requests().map(Request::new).into());
    assert!(schema.execute_batch(batch()).await.is_ok());
    assert!(Executor::execute_batch(&schema, batch()).await.is_ok());
    assert_eq!(*batches.0.lock().unwrap(), [3, 3]);
}

#[tokio::test(start_paused = true)]
async fn no_time_passes_for_a_level() {
    let start = tokio::time::Instant::now();
    let (batches, loader) = rows(TokioTimer::default());
    let query = "{ rows(count: 20) { next { next { value } } } }";
    let data = run(query, loader).await;
    let value = |n: i32| ((n + 1_000_000) * 10 + 1_000_000) * 100;
    let row = |n: i32| value!({ "next": { "next": { "value": value(n) } } });
    assert_eq!(
        data,
        value!({ "rows": (0..20).map(row).collect::<Vec<_>>() })
    );
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(*batches.0.lock().unwrap(), [20, 20, 20]);
}

#[tokio::test(start_paused = true)]
async fn what_waits_before_it_loads_is_in_a_later_batch() {
    let start = tokio::time::Instant::now();
    let (batches, loader) = rows(TokioTimer::default());
    let query = "{ rows(count: 4) { value late(ms: 1) later: late(ms: 5) } }";
    let data = run(query, loader).await;
    let row = |n: i32| value!({ "value": n * 10, "late": n * 10, "later": n * 10 });
    assert_eq!(data, value!({ "rows": [row(0), row(1), row(2), row(3)] }));
    // Only the time that the resolvers wait themselves.
    assert_eq!(start.elapsed(), Duration::from_millis(5));
    // Those that go on together are together.
    assert_eq!(*batches.0.lock().unwrap(), [4, 4, 4]);
}

#[tokio::test(start_paused = true)]
async fn a_delay_is_for_all() {
    let start = tokio::time::Instant::now();
    let (batches, loader) = rows(TokioTimer::default());
    let query = "{ rows(count: 4) { value late(ms: 5) } }";
    run(query, loader.delay(Duration::from_millis(9))).await;
    assert_eq!(start.elapsed(), Duration::from_millis(9));
    assert_eq!(*batches.0.lock().unwrap(), [4]);
}

#[tokio::test(start_paused = true)]
async fn tasks_of_their_own_have_a_millisecond_to_meet() {
    let start = tokio::time::Instant::now();
    let (batches, loader) = rows(TokioTimer::default());
    let loader = Arc::new(loader);
    let mut tasks = tokio::task::JoinSet::new();
    for key in 0..5 {
        let loader = loader.clone();
        tasks.spawn(async move { loader.load_one(key).await });
    }
    assert!(tasks.join_all().await.iter().all(Result::is_ok));
    assert_eq!(start.elapsed(), Duration::from_millis(1));
    assert_eq!(*batches.0.lock().unwrap(), [5]);
}

#[tokio::test]
async fn it_is_no_delay_outside_of_a_schema() {
    let (batches, loader) = rows(Now);
    let loader = loader.without_delay();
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
    let loader = DataLoader::new(Rows::default(), Refuses, Now).without_delay();
    assert_eq!(loader.load_one(1).await, Err(LoadError::NotLoaded));
    let data = run("{ rows(count: 2) { value } }", loader).await;
    let rows = value!([{ "value": null }, { "value": null }]);
    assert_eq!(data, value!({ "rows": rows }));
}

/// Its keys are 0 to `count`, each of which has ten times itself.
async fn load_all(loader: &DataLoader<Rows>, keys: impl IntoIterator<Item = i32>) -> usize {
    let values = loader.load_many(keys).await.unwrap();
    assert!(values.iter().all(|(key, value)| *value == key * 10));
    values.len()
}

#[tokio::test]
async fn many_keys_at_once_are_loaded_in_batches() {
    for (most, count, batches) in [
        (100, 250, vec![100, 100, 50]),
        (100, 200, vec![100, 100]),
        (100, 100, vec![100]),
        (1, 3, vec![1, 1, 1]),
    ] {
        let (rows, loader) = rows(Now);
        let loader = loader.max_batch_size(most).delay(Duration::ZERO);
        assert_eq!(load_all(&loader, 0..count).await, count as usize);
        let mut sizes = rows.0.lock().unwrap().clone();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(sizes, batches, "{most} of {count}");
    }
}

#[tokio::test]
async fn a_key_that_is_there_twice_is_loaded_once_in_all_batches() {
    let (rows, loader) = rows(Now);
    let loader = loader.max_batch_size(10).delay(Duration::ZERO);
    let keys = (0..25).chain(0..25).chain(20..30);
    assert_eq!(load_all(&loader, keys).await, 30);
    assert_eq!(rows.0.lock().unwrap().iter().sum::<usize>(), 30);
    assert!(rows.0.lock().unwrap().iter().all(|size| *size <= 10));
}
