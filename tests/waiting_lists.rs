// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Lists whose items wait, with their futures in memory that several of them share: what
//! they give, and that each future is dropped once, wherever and whenever that happens.

#![cfg(feature = "resolvers")]

use std::{
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context as Task, Poll, Wake, Waker},
    thread,
};

use graphql_turbo::*;

/// What happened to the futures of a request.
#[derive(Default)]
struct Log {
    made: AtomicUsize,
    dropped: AtomicUsize,
    /// Whether they may go on.
    is_open: AtomicBool,
    /// Whether dropping the first of them panics.
    panics: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

impl Log {
    /// Waits until they may go on.
    async fn wait(&self) {
        poll_fn(|cx| {
            if self.is_open.load(SeqCst) {
                return Poll::Ready(());
            }
            self.wakers.lock().unwrap().push(cx.waker().clone());
            Poll::Pending
        })
        .await;
    }

    fn wake_all(&self) {
        for waker in std::mem::take(&mut *self.wakers.lock().unwrap()) {
            waker.wake();
        }
    }

    fn all_are_dropped(&self) -> bool {
        self.made.load(SeqCst) > 0 && self.made.load(SeqCst) == self.dropped.load(SeqCst)
    }
}

/// Held by a future while it waits.
struct Held {
    log: Arc<Log>,
    value: Box<usize>,
}

impl Held {
    fn new(ctx: &Context<'_>) -> Self {
        let log = ctx.data_unchecked::<Arc<Log>>().clone();
        log.made.fetch_add(1, SeqCst);
        Self {
            log,
            value: Box::new(7),
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        assert_eq!(*self.value, 7);
        let before = self.log.dropped.fetch_add(1, SeqCst);
        if before == 0 && self.log.panics.load(SeqCst) && !thread::panicking() {
            panic!("on purpose");
        }
    }
}

#[derive(Clone)]
struct Item {
    id: usize,
    name: String,
}

#[Object]
impl Item {
    async fn id(&self) -> usize {
        self.id
    }

    async fn late(&self, ctx: &Context<'_>, #[graphql(default)] add: usize) -> String {
        let held = Held::new(ctx);
        let field = ctx.field().name().to_owned();
        held.log.wait().await;
        format!("{field} {} {} {}", self.name, self.id + add, held.value)
    }

    /// It has a large future.
    async fn large(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        let filler = [self.id; 90];
        held.log.wait().await;
        filler.iter().sum::<usize>() + *held.value
    }

    /// Only every third one waits.
    async fn seldom(&self, ctx: &Context<'_>) -> usize {
        let held = Held::new(ctx);
        if self.id.is_multiple_of(3) {
            held.log.wait().await;
        }
        self.id * *held.value
    }

    async fn next(&self, ctx: &Context<'_>) -> Item {
        let held = Held::new(ctx);
        held.log.wait().await;
        Item {
            id: self.id + 1,
            name: self.name.clone(),
        }
    }

    async fn items(&self) -> Vec<Item> {
        items(3)
    }

    async fn fails(&self, ctx: &Context<'_>) -> Result<Option<usize>> {
        let held = Held::new(ctx);
        held.log.wait().await;
        match self.id {
            1 => Err("the second".into()),
            id => Ok(Some(id)),
        }
    }
}

fn items(len: usize) -> Vec<Item> {
    let item = |id| Item {
        id,
        name: format!("n{id}"),
    };
    (0..len).map(item).collect()
}

struct Query;

#[Object]
impl Query {
    async fn items(&self, len: usize) -> Vec<Item> {
        items(len)
    }
}

type Tested = Schema<Query, EmptyMutation, EmptySubscription>;
type Answer = Pin<Box<dyn Future<Output = Response> + Send>>;

fn schema() -> Tested {
    Schema::new(Query, EmptyMutation, EmptySubscription).unwrap()
}

fn start(schema: &Tested, query: &str, log: &Arc<Log>) -> Answer {
    let schema = schema.clone();
    let request = Request::new(query).data(log.clone());
    Box::pin(async move { schema.execute(request).await })
}

struct Nobody;

impl Wake for Nobody {
    fn wake(self: Arc<Self>) {}
}

fn poll(answer: &mut Answer) -> Poll<Response> {
    let waker = Waker::from(Arc::new(Nobody));
    answer.as_mut().poll(&mut Task::from_waker(&waker))
}

/// Queries with what each item gives, without the braces around it.
const QUERIES: &[(&str, fn(usize) -> String)] = &[
    ("late", |id| format!(r#""late":"late n{id} {id} 7""#)),
    ("id late", |id| {
        format!(r#""id":{id},"late":"late n{id} {id} 7""#)
    }),
    ("late(add: 2) a: late b: late id", |id| {
        let of = |field: &str, sum| format!(r#""{field}":"late n{id} {sum} 7""#);
        let (late, a, b) = (of("late", id + 2), of("a", id), of("b", id));
        format!(r#"{late},{a},{b},"id":{id}"#)
    }),
    ("large", |id| format!(r#""large":{}"#, 90 * id + 7)),
    ("large late", |id| {
        format!(r#""large":{},"late":"late n{id} {id} 7""#, 90 * id + 7)
    }),
    ("seldom id", |id| {
        format!(r#""seldom":{},"id":{id}"#, 7 * id)
    }),
    ("next { late }", |id| {
        format!(r#""next":{{"late":"late n{id} {} 7"}}"#, id + 1)
    }),
    ("next { id late next { late } }", |id| {
        let late = |sum| format!(r#""late":"late n{id} {sum} 7""#);
        let next = format!(r#""next":{{{}}}"#, late(id + 2));
        format!(r#""next":{{"id":{},{},{next}}}"#, id + 1, late(id + 1))
    }),
    ("items { late }", |_| {
        let item = |id| format!(r#"{{"late":"late n{id} {id} 7"}}"#);
        format!(r#""items":[{},{},{}]"#, item(0), item(1), item(2))
    }),
];

/// Enough that the futures are in more than one piece of memory.
const LEN: usize = 9;

fn query(fields: &str) -> String {
    format!("{{ items(len: {LEN}) {{ {fields} }} }}")
}

#[test]
fn a_list_that_waits_is_done_on_another_thread() {
    let schema = schema();
    for (fields, expected) in QUERIES {
        let items: Vec<_> = (0..LEN).map(|id| format!("{{{}}}", expected(id))).collect();
        let expected = format!(r#"{{"data":{{"items":[{}]}}}}"#, items.join(","));
        // The first request does not know yet how much the futures take.
        for _ in 0..2 {
            let log = Arc::new(Log::default());
            let mut answer = start(&schema, &query(fields), &log);
            assert!(poll(&mut answer).is_pending());
            log.is_open.store(true, SeqCst);
            let other = log.clone();
            let text = thread::spawn(move || {
                other.wake_all();
                let Poll::Ready(response) = poll(&mut answer) else {
                    panic!("it still waits");
                };
                response.into_json_text()
            })
            .join()
            .unwrap();
            assert_eq!(String::from_utf8(text).unwrap(), expected);
            assert!(log.all_are_dropped());
        }
    }
}

#[test]
fn a_list_that_waits_is_dropped_anywhere() {
    let schema = schema();
    for (fields, _) in QUERIES {
        for (panics, is_away) in [(false, false), (false, true), (true, false), (true, true)] {
            let log = Arc::new(Log::default());
            let mut answer = start(&schema, &query(fields), &log);
            assert!(poll(&mut answer).is_pending());
            // Some are done and gone already in the query with some that do not wait.
            if panics && log.dropped.load(SeqCst) > 0 {
                continue;
            }
            log.panics.store(panics, SeqCst);
            let drop_it = move || catch_unwind(AssertUnwindSafe(move || drop(answer))).is_err();
            let did_panic = if is_away {
                thread::spawn(drop_it).join().unwrap()
            } else {
                drop_it()
            };
            assert_eq!(did_panic, panics, "{fields}");
            assert!(log.all_are_dropped(), "{fields}");
            // They are gone.
            log.wake_all();
        }
    }
}

#[test]
fn an_item_that_fails_after_it_waited_is_null() {
    let log = Arc::new(Log::default());
    let mut answer = start(&schema(), "{ items(len: 3) { fails } }", &log);
    assert!(poll(&mut answer).is_pending());
    log.is_open.store(true, SeqCst);
    log.wake_all();
    let Poll::Ready(response) = poll(&mut answer) else {
        panic!("it still waits");
    };
    assert_eq!(
        String::from_utf8(response.into_json_text()).unwrap(),
        concat!(
            r#"{"errors":[{"message":"the second","locations":[{"line":1,"column":19}],"#,
            r#""path":["items",1,"fails"]}],"#,
            r#""data":{"items":[{"fails":0},{"fails":null},{"fails":2}]}}"#
        )
    );
    assert!(log.all_are_dropped());
}
