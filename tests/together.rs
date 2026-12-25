// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a resolver may do while it is called: run other requests, leave the thread,
//! or panic. And an object with more fields than share a waker.
#![cfg(feature = "resolvers")]
#![forbid(unsafe_code)]

use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context as TaskContext, Poll, Wake, Waker},
    thread,
};

use graphql_turbo::*;

/// Polls until it is there, only when it was woken.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Thread(thread::Thread);
    impl Wake for Thread {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Thread(thread::current())));
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
            return value;
        }
        thread::park();
    }
}

async fn turn() {
    let mut first = true;
    std::future::poll_fn(|cx| {
        if std::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(())
    })
    .await;
}

type Made = Schema<Query, EmptyMutation, EmptySubscription>;

struct Query;

struct Inner(i32);

#[Object]
impl Inner {
    async fn soon(&self) -> i32 {
        turn().await;
        self.0
    }

    async fn now(&self) -> String {
        format!("inner {}", self.0)
    }

    async fn later(&self) -> Option<i32> {
        turn().await;
        turn().await;
        Some(self.0 + 1)
    }
}

const ASKED: &str = "{ soon one two inner { soon now later } }";
const SAID: &str = "{soon: \"soon\", one: 1, two: 2, inner: {soon: 3, now: \"inner 3\", later: 4}}";

#[Object]
impl Query {
    async fn soon(&self) -> String {
        turn().await;
        "soon".to_owned()
    }

    async fn one(&self) -> i32 {
        turn().await;
        1
    }

    async fn two(&self) -> i32 {
        turn().await;
        2
    }

    async fn inner(&self) -> Inner {
        turn().await;
        Inner(3)
    }

    /// Runs the schema before it returns.
    async fn nested(&self, ctx: &Context<'_>, depth: i32) -> String {
        let schema = ctx.data_unchecked::<Arc<Mutex<Option<Made>>>>();
        let schema = schema.lock().unwrap().clone().unwrap();
        let query = match depth {
            0 => ASKED.to_owned(),
            depth => format!("{{ one two a: nested(depth: {}) soon }}", depth - 1),
        };
        block_on(schema.execute(query)).data.to_string()
    }

    /// The same on another thread.
    async fn elsewhere(&self, ctx: &Context<'_>) -> String {
        let schema = ctx.data_unchecked::<Arc<Mutex<Option<Made>>>>();
        let schema = schema.lock().unwrap().clone().unwrap();
        thread::scope(|scope| {
            scope
                .spawn(|| block_on(schema.execute(ASKED)).data.to_string())
                .join()
                .unwrap()
        })
    }

    async fn panics(&self, ctx: &Context<'_>) -> i32 {
        // One that is begun and left.
        let schema = ctx.data_unchecked::<Arc<Mutex<Option<Made>>>>();
        let schema = schema.lock().unwrap().clone().unwrap();
        let mut left = Box::pin(schema.execute(ASKED));
        let polled = left
            .as_mut()
            .poll(&mut TaskContext::from_waker(Waker::noop()));
        assert!(polled.is_pending());
        std::mem::forget(left);
        panic!("asked for")
    }
}

/// A schema that has itself in its data, until this is dropped.
struct Own {
    schema: Made,
    own: Arc<Mutex<Option<Made>>>,
}

impl std::ops::Deref for Own {
    type Target = Made;

    fn deref(&self) -> &Made {
        &self.schema
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        self.own.lock().unwrap().take();
    }
}

fn schema() -> Own {
    let own = Arc::new(Mutex::new(None));
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(own.clone())
        .finish()
        .unwrap();
    *own.lock().unwrap() = Some(schema.clone());
    Own { schema, own }
}

#[test]
fn a_resolver_runs_the_schema() {
    let schema = schema();
    let nested =
        "{ soon one a: nested(depth: 0) b: nested(depth: 2) elsewhere two inner { later soon } }";
    let mut said = None;
    for _ in 0..4 {
        let data = block_on(schema.execute(nested)).into_result().unwrap().data;
        let text = data.to_string().replace("\\\"", "\"");
        assert_eq!(text.matches(SAID).count(), 2, "{text}");
        assert!(
            text.ends_with("two: 2, inner: {later: 4, soon: 3}}"),
            "{text}"
        );
        assert_eq!(said.get_or_insert(data.clone()), &data);
        assert_eq!(block_on(schema.execute(ASKED)).data.to_string(), SAID);
    }
}

#[test]
fn a_resolver_panics_after_others_returned() {
    let schema = schema();
    for _ in 0..3 {
        assert_eq!(block_on(schema.execute(ASKED)).data.to_string(), SAID);
        let left = catch_unwind(AssertUnwindSafe(|| {
            block_on(schema.execute("{ soon one two inner { soon } panics }"))
        }));
        assert!(left.is_err());
    }
    assert_eq!(block_on(schema.execute(ASKED)).data.to_string(), SAID);
}

/// Each poll is on another thread, and what is left is dropped on one more.
#[test]
fn every_poll_on_another_thread() {
    struct Nothing;
    impl Wake for Nothing {
        fn wake(self: Arc<Self>) {}
    }

    let schema = schema();
    for leave in 0..6 {
        for _ in 0..2 {
            let schema = schema.clone();
            let mut run: Pin<Box<dyn Future<Output = Response> + Send>> =
                Box::pin(async move { schema.execute(ASKED).await });
            let mut done = None;
            for _ in 0..leave {
                (run, done) = thread::spawn(move || {
                    let waker = Waker::from(Arc::new(Nothing));
                    let done = run.as_mut().poll(&mut TaskContext::from_waker(&waker));
                    (run, done)
                })
                .join()
                .map(|(run, done)| match done {
                    Poll::Ready(res) => (run, Some(res)),
                    Poll::Pending => (run, None),
                })
                .unwrap();
                if done.is_some() {
                    break;
                }
            }
            thread::spawn(move || drop(run)).join().unwrap();
            if let Some(done) = done {
                assert_eq!(done.data.to_string(), SAID);
            }
        }
    }
}

/// Wakers that are used when a test says so.
#[derive(Default)]
struct Bell(Mutex<Vec<(usize, Waker)>>);

impl Bell {
    /// Waits until it was woken `times`.
    async fn wait(&self, name: usize, times: usize) {
        for _ in 0..times {
            let rung = Arc::new(AtomicUsize::new(0));
            struct Ring(Waker, Arc<AtomicUsize>);
            impl Wake for Ring {
                fn wake(self: Arc<Self>) {
                    self.1.store(1, Ordering::SeqCst);
                    self.0.wake_by_ref();
                }
            }
            std::future::poll_fn(|cx| {
                if rung.load(Ordering::SeqCst) == 1 {
                    return Poll::Ready(());
                }
                // The waker of the last poll counts, and no other.
                let ring = Waker::from(Arc::new(Ring(cx.waker().clone(), rung.clone())));
                let mut all = self.0.lock().unwrap();
                all.retain(|it| it.0 != name);
                all.push((name, ring));
                Poll::Pending
            })
            .await;
        }
    }
}

struct Many;

/// What a field of `Many` with selections returns.
struct Part(usize);

#[Object]
impl Part {
    async fn number(&self, ctx: &Context<'_>) -> usize {
        let bell = ctx.data_unchecked::<Arc<Bell>>();
        bell.wait(1000 + self.0, self.0 % 3).await;
        self.0
    }

    async fn name(&self) -> String {
        self.0.to_string()
    }
}

#[Object]
impl Many {
    async fn f0(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(0, 1).await;
        0
    }
    async fn f1(&self) -> usize {
        1
    }
    async fn f2(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(2, 0).await;
        Part(2)
    }
    async fn f3(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(3, 0).await;
        vec![Part(3), Part(503)]
    }
    async fn f4(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(4, 1).await;
        Some("4".into())
    }
    async fn f5(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(5, 3).await;
        5
    }
    async fn f6(&self) -> usize {
        6
    }
    async fn f7(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(7, 1).await;
        Part(7)
    }
    async fn f8(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(8, 2).await;
        vec![Part(8), Part(508)]
    }
    async fn f9(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(9, 1).await;
        Some("9".into())
    }
    async fn f10(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(10, 2).await;
        10
    }
    async fn f11(&self) -> usize {
        11
    }
    async fn f12(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(12, 0).await;
        Part(12)
    }
    async fn f13(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(13, 1).await;
        vec![Part(13), Part(513)]
    }
    async fn f14(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(14, 1).await;
        Some("14".into())
    }
    async fn f15(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(15, 1).await;
        15
    }
    async fn f16(&self) -> usize {
        16
    }
    async fn f17(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(17, 1).await;
        Part(17)
    }
    async fn f18(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(18, 0).await;
        vec![Part(18), Part(518)]
    }
    async fn f19(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(19, 1).await;
        Some("19".into())
    }
    async fn f20(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(20, 3).await;
        20
    }
    async fn f21(&self) -> usize {
        21
    }
    async fn f22(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(22, 0).await;
        Part(22)
    }
    async fn f23(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(23, 2).await;
        vec![Part(23), Part(523)]
    }
    async fn f24(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(24, 1).await;
        Some("24".into())
    }
    async fn f25(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(25, 2).await;
        25
    }
    async fn f26(&self) -> usize {
        26
    }
    async fn f27(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(27, 1).await;
        Part(27)
    }
    async fn f28(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(28, 1).await;
        vec![Part(28), Part(528)]
    }
    async fn f29(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(29, 1).await;
        Some("29".into())
    }
    async fn f30(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(30, 1).await;
        30
    }
    async fn f31(&self) -> usize {
        31
    }
    async fn f32(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(32, 0).await;
        Part(32)
    }
    async fn f33(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(33, 0).await;
        vec![Part(33), Part(533)]
    }
    async fn f34(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(34, 1).await;
        Some("34".into())
    }
    async fn f35(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(35, 3).await;
        35
    }
    async fn f36(&self) -> usize {
        36
    }
    async fn f37(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(37, 1).await;
        Part(37)
    }
    async fn f38(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(38, 2).await;
        vec![Part(38), Part(538)]
    }
    async fn f39(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(39, 1).await;
        Some("39".into())
    }
    async fn f40(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(40, 2).await;
        40
    }
    async fn f41(&self) -> usize {
        41
    }
    async fn f42(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(42, 0).await;
        Part(42)
    }
    async fn f43(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(43, 1).await;
        vec![Part(43), Part(543)]
    }
    async fn f44(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(44, 1).await;
        Some("44".into())
    }
    async fn f45(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(45, 1).await;
        45
    }
    async fn f46(&self) -> usize {
        46
    }
    async fn f47(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(47, 1).await;
        Part(47)
    }
    async fn f48(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(48, 0).await;
        vec![Part(48), Part(548)]
    }
    async fn f49(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(49, 1).await;
        Some("49".into())
    }
    async fn f50(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(50, 3).await;
        50
    }
    async fn f51(&self) -> usize {
        51
    }
    async fn f52(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(52, 0).await;
        Part(52)
    }
    async fn f53(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(53, 2).await;
        vec![Part(53), Part(553)]
    }
    async fn f54(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(54, 1).await;
        Some("54".into())
    }
    async fn f55(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(55, 2).await;
        55
    }
    async fn f56(&self) -> usize {
        56
    }
    async fn f57(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(57, 1).await;
        Part(57)
    }
    async fn f58(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(58, 1).await;
        vec![Part(58), Part(558)]
    }
    async fn f59(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(59, 1).await;
        Some("59".into())
    }
    async fn f60(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(60, 1).await;
        60
    }
    async fn f61(&self) -> usize {
        61
    }
    async fn f62(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(62, 0).await;
        Part(62)
    }
    async fn f63(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(63, 0).await;
        vec![Part(63), Part(563)]
    }
    async fn f64(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(64, 1).await;
        Some("64".into())
    }
    async fn f65(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(65, 3).await;
        65
    }
    async fn f66(&self) -> usize {
        66
    }
    async fn f67(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(67, 1).await;
        Part(67)
    }
    async fn f68(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(68, 2).await;
        vec![Part(68), Part(568)]
    }
    async fn f69(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(69, 1).await;
        Some("69".into())
    }
    async fn f70(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(70, 2).await;
        70
    }
    async fn f71(&self) -> usize {
        71
    }
    async fn f72(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(72, 0).await;
        Part(72)
    }
    async fn f73(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(73, 1).await;
        vec![Part(73), Part(573)]
    }
    async fn f74(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(74, 1).await;
        Some("74".into())
    }
    async fn f75(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(75, 1).await;
        75
    }
    async fn f76(&self) -> usize {
        76
    }
    async fn f77(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(77, 1).await;
        Part(77)
    }
    async fn f78(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(78, 0).await;
        vec![Part(78), Part(578)]
    }
    async fn f79(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(79, 1).await;
        Some("79".into())
    }
    async fn f80(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(80, 3).await;
        80
    }
    async fn f81(&self) -> usize {
        81
    }
    async fn f82(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(82, 0).await;
        Part(82)
    }
    async fn f83(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(83, 2).await;
        vec![Part(83), Part(583)]
    }
    async fn f84(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(84, 1).await;
        Some("84".into())
    }
    async fn f85(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(85, 2).await;
        85
    }
    async fn f86(&self) -> usize {
        86
    }
    async fn f87(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(87, 1).await;
        Part(87)
    }
    async fn f88(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(88, 1).await;
        vec![Part(88), Part(588)]
    }
    async fn f89(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(89, 1).await;
        Some("89".into())
    }
    async fn f90(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(90, 1).await;
        90
    }
    async fn f91(&self) -> usize {
        91
    }
    async fn f92(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(92, 0).await;
        Part(92)
    }
    async fn f93(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(93, 0).await;
        vec![Part(93), Part(593)]
    }
    async fn f94(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(94, 1).await;
        Some("94".into())
    }
    async fn f95(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(95, 3).await;
        95
    }
    async fn f96(&self) -> usize {
        96
    }
    async fn f97(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(97, 1).await;
        Part(97)
    }
    async fn f98(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(98, 2).await;
        vec![Part(98), Part(598)]
    }
    async fn f99(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(99, 1).await;
        Some("99".into())
    }
    async fn f100(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(100, 2).await;
        100
    }
    async fn f101(&self) -> usize {
        101
    }
    async fn f102(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(102, 0).await;
        Part(102)
    }
    async fn f103(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(103, 1).await;
        vec![Part(103), Part(603)]
    }
    async fn f104(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(104, 1).await;
        Some("104".into())
    }
    async fn f105(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(105, 1).await;
        105
    }
    async fn f106(&self) -> usize {
        106
    }
    async fn f107(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(107, 1).await;
        Part(107)
    }
    async fn f108(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(108, 0).await;
        vec![Part(108), Part(608)]
    }
    async fn f109(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(109, 1).await;
        Some("109".into())
    }
    async fn f110(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(110, 3).await;
        110
    }
    async fn f111(&self) -> usize {
        111
    }
    async fn f112(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(112, 0).await;
        Part(112)
    }
    async fn f113(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(113, 2).await;
        vec![Part(113), Part(613)]
    }
    async fn f114(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(114, 1).await;
        Some("114".into())
    }
    async fn f115(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(115, 2).await;
        115
    }
    async fn f116(&self) -> usize {
        116
    }
    async fn f117(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(117, 1).await;
        Part(117)
    }
    async fn f118(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(118, 1).await;
        vec![Part(118), Part(618)]
    }
    async fn f119(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(119, 1).await;
        Some("119".into())
    }
    async fn f120(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(120, 1).await;
        120
    }
    async fn f121(&self) -> usize {
        121
    }
    async fn f122(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(122, 0).await;
        Part(122)
    }
    async fn f123(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(123, 0).await;
        vec![Part(123), Part(623)]
    }
    async fn f124(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(124, 1).await;
        Some("124".into())
    }
    async fn f125(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(125, 3).await;
        125
    }
    async fn f126(&self) -> usize {
        126
    }
    async fn f127(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(127, 1).await;
        Part(127)
    }
    async fn f128(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(128, 2).await;
        vec![Part(128), Part(628)]
    }
    async fn f129(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(129, 1).await;
        Some("129".into())
    }
    async fn f130(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(130, 2).await;
        130
    }
    async fn f131(&self) -> usize {
        131
    }
    async fn f132(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(132, 0).await;
        Part(132)
    }
    async fn f133(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(133, 1).await;
        vec![Part(133), Part(633)]
    }
    async fn f134(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(134, 1).await;
        Some("134".into())
    }
    async fn f135(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(135, 1).await;
        135
    }
    async fn f136(&self) -> usize {
        136
    }
    async fn f137(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(137, 1).await;
        Part(137)
    }
    async fn f138(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(138, 0).await;
        vec![Part(138), Part(638)]
    }
    async fn f139(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(139, 1).await;
        Some("139".into())
    }
    async fn f140(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(140, 3).await;
        140
    }
    async fn f141(&self) -> usize {
        141
    }
    async fn f142(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(142, 0).await;
        Part(142)
    }
    async fn f143(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(143, 2).await;
        vec![Part(143), Part(643)]
    }
    async fn f144(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(144, 1).await;
        Some("144".into())
    }
    async fn f145(&self, ctx: &Context<'_>) -> usize {
        ctx.data_unchecked::<Arc<Bell>>().wait(145, 2).await;
        145
    }
    async fn f146(&self) -> usize {
        146
    }
    async fn f147(&self, ctx: &Context<'_>) -> Part {
        ctx.data_unchecked::<Arc<Bell>>().wait(147, 1).await;
        Part(147)
    }
    async fn f148(&self, ctx: &Context<'_>) -> Vec<Part> {
        ctx.data_unchecked::<Arc<Bell>>().wait(148, 1).await;
        vec![Part(148), Part(648)]
    }
    async fn f149(&self, ctx: &Context<'_>) -> Option<String> {
        ctx.data_unchecked::<Arc<Bell>>().wait(149, 1).await;
        Some("149".into())
    }
}

/// In whatever order the futures are woken, each of them is polled again.
#[test]
fn no_wake_is_lost() {
    const FIELDS: usize = 150;

    struct Task(AtomicUsize);
    impl Wake for Task {
        fn wake(self: Arc<Self>) {
            self.0.store(1, Ordering::SeqCst);
        }
    }

    let bell = Arc::new(Bell::default());
    let schema = Schema::build(Many, EmptyMutation, EmptySubscription)
        .data(bell.clone())
        .finish()
        .unwrap();
    let mut random = 7_u64;
    let mut next = |to: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % to as u64) as usize
    };
    let rounds = if cfg!(miri) { 2 } else { 300 };
    for round in 0..rounds {
        // Some of the fields, in any order.
        let mut fields: Vec<usize> = (0..FIELDS).collect();
        for at in 0..FIELDS {
            fields.swap(at, next(FIELDS));
        }
        fields.truncate(if round % 2 == 0 {
            FIELDS
        } else {
            1 + next(FIELDS)
        });
        let (mut query, mut said) = (String::from("{"), String::from("{"));
        for (at, field) in fields.iter().enumerate() {
            let comma = if at == 0 { "" } else { ", " };
            let part = |it: usize| format!("{{number: {it}, name: \"{it}\"}}");
            let (more, value) = match field % 5 {
                0 | 1 => ("", field.to_string()),
                2 => ("{ number name }", part(*field)),
                3 => (
                    "{ number name }",
                    format!("[{}, {}]", part(*field), part(field + 500)),
                ),
                _ => ("", format!("\"{field}\"")),
            };
            query += &format!(" f{field} {more}");
            said += &format!("{comma}f{field}: {value}");
        }
        query.push('}');
        said.push('}');

        let mut run = Box::pin(schema.execute(query));
        let mut task = Arc::new(Task(AtomicUsize::new(1)));
        let res = loop {
            // It is polled when it was woken, and sometimes when not.
            if task.0.swap(0, Ordering::SeqCst) == 1 || next(8) == 0 {
                if next(4) == 0 {
                    task = Arc::new(Task(AtomicUsize::new(0)));
                }
                let waker = Waker::from(task.clone());
                if let Poll::Ready(res) = run.as_mut().poll(&mut TaskContext::from_waker(&waker)) {
                    break res;
                }
                // What was woken while it was polled counts for the last waker.
            }
            let woken: Vec<Waker> = {
                let mut all = bell.0.lock().unwrap();
                assert!(
                    !all.is_empty() || task.0.load(Ordering::SeqCst) == 1,
                    "a wake was lost in round {round}"
                );
                let count = (1 + next(5)).min(all.len());
                (0..count)
                    .map(|_| {
                        let at = next(all.len());
                        all.swap_remove(at).1
                    })
                    .collect()
            };
            if next(3) == 0 {
                thread::spawn(move || woken.into_iter().for_each(Waker::wake))
                    .join()
                    .unwrap();
            } else {
                woken.into_iter().for_each(Waker::wake);
            }
        };
        assert_eq!(res.into_result().unwrap().data.to_string(), said);
    }
}
