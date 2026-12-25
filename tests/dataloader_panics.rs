// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a panic leaves of the batch that others have a part in.
#![cfg(all(feature = "dataloader", feature = "tokio", feature = "resolvers"))]

use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Context as TaskContext, Waker},
    time::Duration,
};

use futures_util::FutureExt;
use graphql_turbo::{
    dataloader::{DataLoader, Loader},
    runtime::{TokioSpawner, TokioTimer},
    *,
};

/// Fails a test that would hang.
const LONG: Duration = Duration::from_secs(60);

struct Tens;

impl Loader<i32> for Tens {
    type Value = i32;
    type Error = ();

    async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, ()> {
        Ok(keys.iter().map(|key| Some(key * 10)).collect())
    }
}

/// Panics when it is cloned, once.
struct Fragile(i32, AtomicBool);

impl Fragile {
    fn new(key: i32, panics: bool) -> Self {
        Self(key, AtomicBool::new(panics))
    }
}

impl Clone for Fragile {
    fn clone(&self) -> Self {
        assert!(!self.1.swap(false, Ordering::SeqCst), "no copy of it");
        Self::new(self.0, false)
    }
}

impl PartialEq for Fragile {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for Fragile {}

impl std::hash::Hash for Fragile {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl Loader<Fragile> for Tens {
    type Value = i32;
    type Error = ();

    async fn load(&self, keys: &[Fragile]) -> Result<Vec<Option<i32>>, ()> {
        Ok(keys.iter().map(|key| Some(key.0 * 10)).collect())
    }
}

type Shared = Arc<DataLoader<Tens>>;

struct Query;

#[Object]
impl Query {
    async fn ten(&self, ctx: &Context<'_>, key: i32) -> Option<i32> {
        ctx.data_unchecked::<Shared>().load_one(key).await.ok()?
    }

    /// Panics once another request has a part in the batch of this one.
    async fn panics(&self, ctx: &Context<'_>) -> bool {
        let (joins, joined) = ctx
            .data_unchecked::<Mutex<Barrier>>()
            .lock()
            .unwrap()
            .take()
            .unwrap();
        joins.send(()).unwrap();
        joined.recv_timeout(LONG).unwrap();
        panic!("a resolver may do so");
    }

    async fn blocks(&self, ctx: &Context<'_>) -> Option<i32> {
        let loader = ctx.data_unchecked::<Shared>().clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::block_in_place(|| runtime.block_on(loader.load_one(4)).ok()?)
    }
}

type Barrier = Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>;

fn schema(loader: &Shared) -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(loader.clone())
        .finish()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panic_in_one_request_leaves_the_batch_to_the_others() {
    let loader = Arc::new(DataLoader::new(
        Tens,
        TokioSpawner::current(),
        TokioTimer::default(),
    ));
    let schema = schema(&loader);

    let (joins, may_join) = mpsc::channel();
    let (joined, has_joined) = mpsc::channel();
    let first = Request::new("{ ten(key: 1) panics }")
        .data::<Mutex<Barrier>>(Mutex::new(Some((joins, has_joined))));
    let first = tokio::spawn({
        let schema = schema.clone();
        async move { schema.execute(first).await }
    });

    let other = std::thread::spawn(move || {
        may_join.recv_timeout(LONG).unwrap();
        let mut request = Box::pin(async move { schema.execute("{ ten(key: 2) }").await });
        let mut cx = TaskContext::from_waker(Waker::noop());
        assert!(request.as_mut().poll(&mut cx).is_pending());
        joined.send(()).unwrap();
        request
    });
    let other = tokio::task::spawn_blocking(|| other.join().unwrap())
        .await
        .unwrap();

    assert!(first.await.unwrap_err().is_panic());
    let answer = tokio::time::timeout(LONG, other).await.unwrap();
    assert_eq!(answer.data, value!({ "ten": 20 }));
}

#[tokio::test]
async fn a_key_that_panics_takes_no_place() {
    let loader = DataLoader::new(Tens, TokioSpawner::current(), TokioTimer::default());
    {
        let mut one = pin!(loader.load_one(Fragile::new(1, true)));
        let poll = catch_unwind(AssertUnwindSafe(|| one.as_mut().now_or_never()));
        assert!(poll.is_err());
    }
    let both = futures_util::future::join(
        loader.load_one(Fragile::new(2, false)),
        loader.load_one(Fragile::new(3, false)),
    );
    let both = tokio::time::timeout(LONG, both).await.unwrap();
    assert_eq!(both, (Ok(Some(20)), Ok(Some(30))));
}

#[tokio::test]
async fn what_came_before_a_key_that_panics_is_loaded_with_the_next_batch() {
    let loader = DataLoader::new(Tens, TokioSpawner::current(), TokioTimer::default());
    {
        let keys = [Fragile::new(1, false), Fragile::new(2, true)];
        let mut many = pin!(loader.load_many(keys));
        let poll = catch_unwind(AssertUnwindSafe(|| many.as_mut().now_or_never()));
        assert!(poll.is_err());
    }
    let one = loader.load_one(Fragile::new(3, false));
    assert_eq!(tokio::time::timeout(LONG, one).await.unwrap(), Ok(Some(30)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resolver_that_blocks_gets_its_value_with_a_delay() {
    let loader = DataLoader::new(Tens, TokioSpawner::current(), TokioTimer::default())
        .delay(Duration::from_millis(1));
    let schema = schema(&Arc::new(loader));
    let request = tokio::spawn(async move { schema.execute("{ blocks }").await });
    let answer = tokio::time::timeout(LONG, request).await.unwrap().unwrap();
    assert_eq!(answer.data, value!({ "blocks": 40 }));
}
