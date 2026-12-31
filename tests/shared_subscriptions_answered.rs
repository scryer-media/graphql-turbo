// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is still held once subscribers were answered, and answers that are made on another thread.

#![cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]

use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context as TaskContext, Poll, Wake, Waker},
    thread,
};

use futures_util::{FutureExt, StreamExt, stream::BoxStream};
use graphql_turbo::{
    extensions::{EventSharing, Extension, ExtensionFactory},
    runtime::{FutureObj, Spawn, SpawnError},
    shared_subscriptions::*,
    *,
};

#[path = "support/tasks.rs"]
#[allow(dead_code)]
mod tasks;

use tasks::{NoTimer, Tasks};

struct Item {
    number: i32,
    /// Where a resolver notes what its error has.
    source: Arc<Mutex<Weak<String>>>,
}

#[Object]
impl Item {
    async fn number(&self) -> i32 {
        self.number
    }

    async fn twice(&self) -> i32 {
        self.number * 2
    }

    async fn panics(&self) -> i32 {
        panic!("a resolver panics")
    }

    async fn fails(&self) -> Result<Option<i32>> {
        let source = Arc::new("what the application gave its error".to_owned());
        *self.source.lock().unwrap() = Arc::downgrade(&source);
        Err(Error::new("no").with_source(source))
    }
}

struct Query;

#[Object]
impl Query {
    async fn zero(&self) -> i32 {
        0
    }
}

struct Subscription {
    items: SharedEvents<Item>,
    scope: Arc<u8>,
}

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn item(&self) -> SharedStream<Item> {
        self.items.subscribe()
    }

    #[graphql(shared)]
    async fn scoped(&self) -> SharedStream<Item> {
        self.items.subscribe_scoped(self.scope.clone())
    }
}

/// An extension that does nothing.
struct Nothing;

impl Extension for Nothing {}

impl ExtensionFactory for Nothing {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }

    fn event_sharing(&self) -> EventSharing {
        EventSharing::WithoutResolve
    }
}

type TestSchema = Schema<Query, EmptyMutation, Subscription>;

fn builder(
    items: &SharedEvents<Item>,
    scope: Arc<u8>,
) -> SchemaBuilder<Query, EmptyMutation, Subscription> {
    let items = items.clone();
    Schema::build(Query, EmptyMutation, Subscription { items, scope })
        .document_cache(DocumentCacheOptions::default())
}

fn schema(items: &SharedEvents<Item>, has_extension: bool) -> TestSchema {
    let schema = builder(items, Arc::default());
    let schema = match has_extension {
        true => schema.extension(Nothing),
        false => schema,
    };
    schema.finish().unwrap()
}

/// Whether a subscriber that has its answer, and does not ask for the next one, still holds it.
fn holds_what_it_was_sent(has_extension: bool) -> bool {
    let items = SharedEvents::new(Tasks, NoTimer, SharedOptions::new(4, Lag::Skip));
    let schema = schema(&items, has_extension);
    let source = Arc::new(Mutex::new(Weak::new()));
    let mut responses = schema
        .execute_stream("subscription { item { fails } }")
        .boxed();
    assert!(responses.next().now_or_never().is_none());
    let item = Item {
        number: 1,
        source: source.clone(),
    };
    assert_eq!(items.send(item).unwrap().subscribers(), 1);
    let mut response = responses.next().now_or_never();
    while response.is_none() && Tasks::run() {
        response = responses.next().now_or_never();
    }
    let response = response.unwrap().unwrap();
    assert_eq!(response.errors.len(), 1);
    // The error has it, so this is what shows who holds the answer.
    assert!(source.lock().unwrap().upgrade().is_some());
    drop(response);
    while Tasks::run() {}
    assert_eq!(Tasks::count(), 0);
    assert_eq!(items.stats().answer_bytes, 0);
    let is_held = source.lock().unwrap().upgrade().is_some();
    drop(responses);
    // With the subscriber it is gone in any case, so nothing else held it.
    assert!(source.lock().unwrap().upgrade().is_none());
    is_held
}

#[test]
fn who_was_answered_does_not_hold_the_answer_with_an_extension() {
    assert!(!holds_what_it_was_sent(true));
}

#[test]
fn who_was_answered_does_not_hold_the_answer() {
    assert!(!holds_what_it_was_sent(false));
}

/// A group without members, one of whose resolvers panicked, is remembered for as long as the event
/// is there, and no longer if nothing else is sent.
#[test]
fn a_group_that_panicked_is_forgotten_with_the_event() {
    for (is_taken, is_by_key) in [(true, false), (false, false), (true, true), (false, true)] {
        let options = SharedOptions::new(4, Lag::Skip);
        let options = match is_by_key {
            true => options.delivery(Delivery::latest_by_key(4, |item: &Item| item.number)),
            false => options,
        };
        let items = SharedEvents::new(Tasks, NoTimer, options);
        let scope = Arc::new(1);
        let schema = builder(&items, scope.clone()).finish().unwrap();
        let next = |responses: &mut BoxStream<'static, Response>| {
            let mut response = responses.next().now_or_never();
            while response.is_none() && Tasks::run() {
                response = responses.next().now_or_never();
            }
            response.map(Option::unwrap)
        };
        let subscribe = |field: &str| {
            let query = format!("subscription {{ scoped {{ {field} }} }}");
            let mut responses = schema.execute_stream(query).boxed();
            assert!(next(&mut responses).is_none());
            responses
        };
        let nobody = Arc::strong_count(&scope);
        let mut slow = subscribe("number");
        let only_slow = Arc::strong_count(&scope);
        let mut fast = subscribe("panics");
        let item = Item {
            number: 1,
            source: Arc::default(),
        };
        items.send(item).unwrap();
        assert_eq!(next(&mut fast).unwrap().errors.len(), 1);
        drop(fast);
        // The other one has yet to take the event.
        assert!(Arc::strong_count(&scope) > only_slow);
        let left = if is_taken {
            assert_eq!(next(&mut slow).unwrap().errors, []);
            only_slow
        } else {
            drop(slow);
            nobody
        };
        assert_eq!(Arc::strong_count(&scope), left);
    }
}

/// Hands each task to another thread.
struct Elsewhere(Mutex<mpsc::Sender<FutureObj<'static, ()>>>);

impl Spawn for Elsewhere {
    fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        self.0.lock().unwrap().send(future).unwrap();
        Ok(())
    }
}

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Two groups, whose members wait before the answers are made on another thread. Each is woken,
/// and has the answer of its own group and event.
#[test]
fn answers_of_another_thread_reach_those_who_wait() {
    let (to_worker, tasks) = mpsc::channel::<FutureObj<'static, ()>>();
    let (go, gone) = (mpsc::channel::<usize>(), mpsc::channel::<()>());
    let ((go, may_go), (is_done, done)) = (go, gone);
    let worker = thread::spawn(move || {
        for many in may_go {
            for _ in 0..many {
                let mut task = tasks.recv().unwrap();
                let mut cx = TaskContext::from_waker(Waker::noop());
                assert!(task.poll_unpin(&mut cx).is_ready());
            }
            is_done.send(()).unwrap();
        }
    });
    let spawner = Elsewhere(Mutex::new(to_worker));
    let items = SharedEvents::new(spawner, NoTimer, SharedOptions::new(4, Lag::Skip));
    let schema = schema(&items, false);
    let mut all: Vec<(BoxStream<'static, Response>, Arc<Wakes>, i32)> = Vec::new();
    for at in 0..6 {
        let field = ["n: number", "n: twice"][at % 2];
        let query = format!("subscription {{ item {{ {field} }} }}");
        let responses = schema.execute_stream(query).boxed();
        all.push((responses, Arc::default(), at as i32 % 2 + 1));
    }
    let poll = |(responses, wakes, _): &mut (BoxStream<'static, Response>, Arc<Wakes>, i32)| {
        let waker = Waker::from(wakes.clone());
        responses.poll_next_unpin(&mut TaskContext::from_waker(&waker))
    };
    assert!(all.iter_mut().all(|one| poll(one).is_pending()));
    for number in 1..=20 {
        let item = Item {
            number,
            source: Arc::default(),
        };
        items.send(item).unwrap();
        assert!(all.iter_mut().all(|one| poll(one).is_pending()));
        let before = Vec::from_iter(all.iter().map(|one| one.1.0.load(Ordering::SeqCst)));
        go.send(2).unwrap();
        done.recv().unwrap();
        for (one, before) in all.iter_mut().zip(before) {
            assert!(one.1.0.load(Ordering::SeqCst) > before, "it is woken");
            let Poll::Ready(Some(response)) = poll(one) else {
                panic!("there is an answer")
            };
            let mut text = Vec::new();
            response.write_json(&mut text).unwrap();
            let expected = format!(r#"{{"data":{{"item":{{"n":{}}}}}}}"#, number * one.2);
            assert_eq!(String::from_utf8(text).unwrap(), expected);
            assert!(poll(one).is_pending());
        }
    }
    drop(go);
    worker.join().unwrap();
}
