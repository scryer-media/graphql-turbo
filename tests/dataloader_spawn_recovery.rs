// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the tasks of a `DataLoader` leave behind that never run, run late, or are
//! dropped.
//!
//! There is no runtime here and no time: a test has the tasks in its hand, and polls
//! what waits only after it was woken. What would wait forever fails at once.
#![cfg(feature = "dataloader")]

use std::{
    future::{Future, pending, ready},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};

use futures_util::{FutureExt, future::BoxFuture};
use graphql_turbo::{
    dataloader::{DataLoader, LoadError, Loader},
    runtime::{FutureObj, Spawn, SpawnError, Timer},
};

type Task = FutureObj<'static, ()>;

/// Time that has passed.
struct Now;

impl Timer for Now {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(ready(()))
    }
}

/// Time that never passes.
struct Never;

impl Timer for Never {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(pending())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Down;

#[derive(Clone, Copy)]
enum Backend {
    Answers,
    Fails,
    NeverAnswers,
}

/// Loads a key as itself, and notes the batches.
#[derive(Clone)]
struct Same(Backend, Arc<Mutex<Vec<Vec<i32>>>>);

impl Loader<i32> for Same {
    type Value = i32;
    type Error = Down;

    async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, Down> {
        self.1.lock().unwrap().push(keys.to_vec());
        match self.0 {
            Backend::Answers => Ok(keys.iter().copied().map(Some).collect()),
            Backend::Fails => Err(Down),
            Backend::NeverAnswers => pending().await,
        }
    }
}

#[derive(Clone, Copy)]
enum Refusal {
    Returns,
    Panics,
}

#[derive(Default)]
struct Tasks {
    /// How many it was given.
    given: usize,
    /// Which one it refuses, and how.
    refuses: Option<(usize, Refusal)>,
    /// What happens elsewhere while it refuses that.
    meanwhile: Option<Box<dyn FnOnce() + Send>>,
    accepted: Vec<Task>,
}

#[derive(Clone, Default)]
struct Spawner(Arc<Mutex<Tasks>>);

impl Spawner {
    fn refusing(at: usize, how: Refusal) -> Self {
        Self(Arc::new(Mutex::new(Tasks {
            refuses: Some((at, how)),
            ..Default::default()
        })))
    }

    fn given(&self) -> usize {
        self.0.lock().unwrap().given
    }

    fn accepted(&self) -> Vec<Task> {
        std::mem::take(&mut self.0.lock().unwrap().accepted)
    }

    fn run_accepted(&self) {
        self.accepted().into_iter().for_each(run);
    }
}

impl Spawn for Spawner {
    fn spawn_obj(&self, task: Task) -> Result<(), SpawnError> {
        let (how, meanwhile) = {
            let mut tasks = self.0.lock().unwrap();
            let at = tasks.given;
            tasks.given += 1;
            match tasks.refuses {
                Some((refused, how)) if refused == at => (how, tasks.meanwhile.take()),
                _ => {
                    tasks.accepted.push(task);
                    return Ok(());
                }
            }
        };
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        match how {
            Refusal::Returns => Err(SpawnError::shutdown()),
            Refusal::Panics => panic!("a spawner may do so"),
        }
    }
}

fn run(task: Task) {
    task.now_or_never().expect("nothing keeps the task");
}

type Loads = Arc<DataLoader<Same>>;

fn loads(spawner: &Spawner, max_batch_size: usize) -> (Loads, Same) {
    let same = Same(Backend::Answers, Arc::default());
    let loader = DataLoader::new(same.clone(), spawner.clone(), Now);
    (Arc::new(loader.max_batch_size(max_batch_size)), same)
}

type Loaded = Result<Vec<(i32, i32)>, LoadError<Down>>;

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A call of `load_many` for one key.
struct Call {
    future: BoxFuture<'static, Loaded>,
    woken: Arc<Woken>,
}

impl Call {
    fn new(loader: &Loads, key: i32) -> Self {
        let loader = loader.clone();
        Self {
            future: Box::pin(async move {
                let loaded = loader.load_many([key]).await?;
                Ok(loaded.into_iter().collect())
            }),
            woken: Arc::new(Woken(AtomicBool::new(false))),
        }
    }

    /// One that waits.
    fn waiting(loader: &Loads, key: i32) -> Self {
        let mut call = Self::new(loader, key);
        assert!(call.poll().is_pending());
        call
    }

    fn poll(&mut self) -> Poll<Loaded> {
        let waker = Waker::from(self.woken.clone());
        self.future.as_mut().poll(&mut Context::from_waker(&waker))
    }

    fn still_waits(&self) -> bool {
        !self.woken.0.load(Ordering::SeqCst)
    }

    /// The end of one that waited.
    fn end(mut self) -> Loaded {
        assert!(!self.still_waits(), "nobody woke it");
        let Poll::Ready(loaded) = self.poll() else {
            panic!("it was woken for nothing");
        };
        loaded
    }
}

fn loaded(key: i32) -> Loaded {
    Ok(vec![(key, key)])
}

const NOT_LOADED: Loaded = Err(LoadError::NotLoaded);

#[test]
fn a_refused_batch_ends_and_the_key_can_be_loaded_again() {
    let spawner = Spawner::refusing(0, Refusal::Returns);
    let (loader, _) = loads(&spawner, 100);
    assert_eq!(Call::new(&loader, 7).poll(), Poll::Ready(NOT_LOADED));

    let again = Call::waiting(&loader, 7);
    spawner.run_accepted();
    assert_eq!(again.end(), loaded(7));
    assert_eq!(spawner.given(), 2);
}

#[test]
fn a_spawner_that_panics_leaves_no_batch_behind() {
    // The task of a batch that waits for more keys, and that of a full one.
    for max_batch_size in [100, 1] {
        let spawner = Spawner::refusing(0, Refusal::Panics);
        let (loader, _) = loads(&spawner, max_batch_size);
        let mut first = Call::new(&loader, 7);
        assert!(catch_unwind(AssertUnwindSafe(|| first.poll())).is_err());

        let again = Call::waiting(&loader, 7);
        spawner.run_accepted();
        assert_eq!(again.end(), loaded(7));
    }
}

#[test]
fn an_old_timer_leaves_a_newer_batch_alone() {
    let spawner = Spawner::default();
    let (loader, same) = loads(&spawner, 2);
    let first = Call::waiting(&loader, 7);
    // The batch is full with this one, and does not wait for its timer.
    let second = Call::waiting(&loader, 8);
    let newer = Call::waiting(&loader, 9);
    let Ok([old_timer, full, new_timer]) = <[Task; 3]>::try_from(spawner.accepted()) else {
        panic!("there are three tasks");
    };

    run(full);
    assert_eq!(first.end(), loaded(7));
    assert_eq!(second.end(), loaded(8));

    run(old_timer);
    assert!(newer.still_waits(), "its own timer has not ended");
    let last = Call::waiting(&loader, 10);

    // This fills the newer batch, which its timer then finds gone.
    spawner.run_accepted();
    run(new_timer);
    assert_eq!(newer.end(), loaded(9));
    assert_eq!(last.end(), loaded(10));
    assert_eq!(*same.1.lock().unwrap(), [[7, 8], [9, 10]]);
}

#[test]
fn a_call_that_is_dropped_takes_nothing_from_the_others() {
    for (backend, answer) in [
        (Backend::Answers, loaded(2)),
        (Backend::Fails, Err(LoadError::Loader(Down))),
    ] {
        let spawner = Spawner::default();
        let same = Same(backend, Arc::default());
        let loader = Arc::new(DataLoader::new(same, spawner.clone(), Now));
        // It also is the one whose key started the timer.
        let dropped = Call::waiting(&loader, 1);
        let other = Call::waiting(&loader, 2);
        drop(dropped);
        spawner.run_accepted();
        assert_eq!(other.end(), answer);
    }
}

/// Sets what others do while the spawner refuses a task. Returns their calls.
fn meanwhile(spawner: &Spawner, loader: &Loads, keys: &'static [i32]) -> Arc<Mutex<Vec<Call>>> {
    let calls: Arc<Mutex<Vec<Call>>> = Arc::default();
    let (loader, made) = (loader.clone(), calls.clone());
    spawner.0.lock().unwrap().meanwhile = Some(Box::new(move || {
        let waiting = keys.iter().map(|key| Call::waiting(&loader, *key));
        made.lock().unwrap().extend(waiting);
    }));
    calls
}

#[test]
fn a_refused_batch_ends_for_all_who_wait() {
    let spawner = Spawner::refusing(0, Refusal::Returns);
    let (loader, _) = loads(&spawner, 100);
    let others = meanwhile(&spawner, &loader, &[8, 9, 7]);
    assert_eq!(Call::new(&loader, 7).poll(), Poll::Ready(NOT_LOADED));
    let others = std::mem::take(&mut *others.lock().unwrap());
    assert_eq!(others.len(), 3);
    for other in others {
        assert_eq!(other.end(), NOT_LOADED);
    }

    let again = Call::waiting(&loader, 7);
    spawner.run_accepted();
    assert_eq!(again.end(), loaded(7));
}

#[test]
fn a_refused_timer_leaves_the_full_batch_and_a_newer_one() {
    let spawner = Spawner::refusing(0, Refusal::Returns);
    let (loader, same) = loads(&spawner, 2);
    // The first of them fills the batch, so its timer is not needed any more.
    let others = meanwhile(&spawner, &loader, &[8, 9]);
    let first = Call::waiting(&loader, 7);
    let others = std::mem::take(&mut *others.lock().unwrap());
    let Ok([full, newer]) = <[Call; 2]>::try_from(others) else {
        panic!("there are two calls");
    };
    assert!(full.still_waits() && newer.still_waits());

    spawner.run_accepted();
    assert_eq!(first.end(), loaded(7));
    assert_eq!(full.end(), loaded(8));
    assert_eq!(newer.end(), loaded(9));
    assert_eq!(*same.1.lock().unwrap(), [vec![7, 8], vec![9]]);
    assert_eq!(spawner.given(), 3);
}

#[test]
fn a_full_batch_that_is_refused_ends_and_can_be_loaded_again() {
    let spawner = Spawner::refusing(1, Refusal::Returns);
    let (loader, _) = loads(&spawner, 2);
    let first = Call::waiting(&loader, 7);
    assert_eq!(Call::new(&loader, 8).poll(), Poll::Ready(NOT_LOADED));
    assert_eq!(first.end(), NOT_LOADED);

    let again = Call::waiting(&loader, 7);
    // The timer of the batch that was refused is one of them.
    spawner.run_accepted();
    assert_eq!(again.end(), loaded(7));
}

#[test]
fn a_task_may_be_dropped_wherever_it_is() {
    type Make = fn(Spawner) -> DataLoader<Same>;
    let not_polled: Make = |spawner| {
        let same = Same(Backend::Answers, Arc::default());
        DataLoader::new(same, spawner, Now)
    };
    let before_the_timer_ends: Make = |spawner| {
        let same = Same(Backend::Answers, Arc::default());
        DataLoader::new(same, spawner, Never)
    };
    let while_it_loads: Make = |spawner| {
        let same = Same(Backend::NeverAnswers, Arc::default());
        DataLoader::new(same, spawner, Now)
    };
    for (make, polls) in [
        (not_polled, false),
        (before_the_timer_ends, true),
        (while_it_loads, true),
    ] {
        let spawner = Spawner::default();
        let loader = Arc::new(make(spawner.clone()));
        // Also a second time: nothing of the first batch is left.
        for given in 1..=2 {
            let calls = [7, 8].map(|key| Call::waiting(&loader, key));
            assert_eq!(spawner.given(), given);
            let mut tasks = spawner.accepted();
            if polls {
                let mut cx = Context::from_waker(Waker::noop());
                for task in &mut tasks {
                    assert!(task.poll_unpin(&mut cx).is_pending());
                }
            }
            assert!(calls.iter().all(Call::still_waits));
            drop(tasks);
            for call in calls {
                assert_eq!(call.end(), NOT_LOADED);
            }
        }
    }
}
