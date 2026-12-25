// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! This library next to async-graphql, with one schema and the same requests.
//!
//! ```sh
//! cd benches/versus
//! cargo run --release                 # instructions, allocations and time
//! cargo run --release -- http         # requests per second over HTTP
//! ```
//!
//! A case is all that a server does for a request once it has the query: run it
//! and write the response as JSON. Instructions are counted on macOS only.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    future::Future,
    hint::black_box,
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    task::{Context, Poll},
    time::Instant,
};

use futures_util::StreamExt;
use serde_json::{Value, json};

mod http;
#[path = "../../../tests/support/instructions.rs"]
mod instructions;
mod queries;

#[allow(dead_code)]
mod turbo {
    use graphql_turbo as library;
    use graphql_turbo_axum as library_axum;

    /// Borrowed from the request.
    macro_rules! read_text {
        ($object:ident) => {
            $object!(&str);
        };
    }
    include!("schema.rs");

    pub fn schema(rows: bool) -> Orders {
        builder(rows).finish().unwrap()
    }

    /// What a loader returns.
    type Loaded<V> = Vec<Option<V>>;

    fn loaded<V>(keys: &[i32], value: impl Fn(i32) -> V) -> Loaded<V> {
        keys.iter().map(|key| Some(value(*key))).collect()
    }

    /// With the option to keep the queries that ran.
    pub fn schema_with_cache() -> Orders {
        let cache = DocumentCacheOptions {
            entries: 64,
            ..Default::default()
        };
        builder(true).document_cache(cache).finish().unwrap()
    }

    pub fn write(response: Response) -> Vec<u8> {
        response.into_json_text()
    }
}

#[allow(dead_code)]
mod upstream {
    use async_graphql as library;
    use async_graphql_axum as library_axum;

    /// It has no text that is not copied.
    macro_rules! read_text {
        ($object:ident) => {
            $object!(String);
        };
    }
    include!("schema.rs");

    pub fn schema(rows: bool) -> Orders {
        builder(rows).finish()
    }

    /// What a loader returns.
    type Loaded<V> = std::collections::HashMap<i32, V>;

    fn loaded<V>(keys: &[i32], value: impl Fn(i32) -> V) -> Loaded<V> {
        keys.iter().map(|key| (*key, value(*key))).collect()
    }

    /// As its integration for axum writes one.
    pub fn write(response: Response) -> Vec<u8> {
        serde_json::to_vec(&response).unwrap()
    }
}

/// Waits once, and is woken at once.
#[derive(Default)]
pub struct Once(bool);

impl Future for Once {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Runs the tasks of a loader, which wait for the others that are ready and not for
/// a time.
#[derive(Default)]
pub struct Here;

impl futures_util::task::Spawn for Here {
    fn spawn_obj(
        &self,
        task: futures_util::task::FutureObj<'static, ()>,
    ) -> Result<(), futures_util::task::SpawnError> {
        tokio::spawn(task);
        Ok(())
    }
}

/// Counts what is allocated.
struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: the system's allocator does it all.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        // SAFETY: as the caller promised.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        // SAFETY: as the caller promised.
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size.saturating_sub(layout.size()) as u64, Relaxed);
        // SAFETY: as the caller promised.
        unsafe { System.realloc(memory, layout, size) }
    }
}

#[derive(Clone, Copy)]
struct Cost {
    instructions: u64,
    allocations: u64,
    bytes: u64,
    nanos: u64,
}

/// What one call of `run` takes, the least of several rounds.
fn measure(times: u32, mut run: impl FnMut()) -> Cost {
    for _ in 0..times.div_ceil(4) {
        run();
    }
    let mut best = Cost {
        instructions: u64::MAX,
        allocations: u64::MAX,
        bytes: u64::MAX,
        nanos: u64::MAX,
    };
    for _ in 0..5 {
        let before = (ALLOCATIONS.load(Relaxed), BYTES.load(Relaxed));
        let (count, start) = (instructions::retired(), Instant::now());
        for _ in 0..times {
            run();
        }
        let nanos = start.elapsed().as_nanos() as u64;
        let count = instructions::retired().unwrap_or(0) - count.unwrap_or(0);
        let each = u64::from(times);
        best.instructions = best.instructions.min(count / each);
        best.nanos = best.nanos.min(nanos / each);
        best.allocations = best
            .allocations
            .min((ALLOCATIONS.load(Relaxed) - before.0) / each);
        best.bytes = best.bytes.min((BYTES.load(Relaxed) - before.1) / each);
    }
    best
}

fn print(name: &str, fork: Cost, upstream: Cost, known: Option<Cost>) {
    let ratio = |of: fn(Cost) -> u64| of(upstream) as f64 / of(fork).max(1) as f64;
    let known = known.map_or(String::new(), |known| {
        format!(
            "{} ({:.2}x)",
            known.instructions,
            upstream.instructions as f64 / known.instructions as f64
        )
    });
    println!(
        "| {name} | {} | {} | {:.2}x | {} | {} | {:.2}x | {} | {} | {:.2}x | {:.1} | {:.1} | {:.2}x | {known} |",
        fork.instructions,
        upstream.instructions,
        ratio(|cost| cost.instructions),
        fork.allocations,
        upstream.allocations,
        ratio(|cost| cost.allocations),
        fork.bytes,
        upstream.bytes,
        ratio(|cost| cost.bytes),
        fork.nanos as f64 / 1e3,
        upstream.nanos as f64 / 1e3,
        ratio(|cost| cost.nanos),
    );
}

fn compare() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (fork, known, upstream) = (
        turbo::schema(true),
        turbo::schema_with_cache(),
        upstream::schema(true),
    );
    println!(
        "| case | instructions: turbo | upstream | ratio | allocations: turbo | upstream | ratio \
         | bytes: turbo | upstream | ratio | us: turbo | upstream | ratio | turbo, query kept |"
    );
    println!("|{}", "---|".repeat(14));
    for case in queries::cases() {
        let run_fork = |schema: &turbo::Orders| {
            let request = turbo::request(&case.query, &case.variables);
            turbo::write(runtime.block_on(schema.execute(request)))
        };
        let run_upstream = || {
            let request = upstream::request(&case.query, &case.variables);
            upstream::write(runtime.block_on(upstream.execute(request)))
        };
        let answers = [run_fork(&fork), run_fork(&known), run_upstream()];
        let [ours, ours_known, theirs]: [Value; 3] = answers
            .each_ref()
            .map(|answer| serde_json::from_slice(answer).unwrap());
        assert_eq!(ours.get("errors"), None, "{}", case.name);
        assert_eq!(theirs.get("errors"), None, "{}", case.name);
        assert_eq!(ours, ours_known);
        if case.same {
            assert_eq!(ours, theirs, "{}", case.name);
        } else {
            eprintln!(
                "{}: {} and {} bytes",
                case.name,
                answers[0].len(),
                answers[2].len()
            );
        }
        let name = format!("{}, {} B", case.name, answers[0].len());
        print(
            &name,
            measure(case.times, || drop(black_box(run_fork(&fork)))),
            measure(case.times, || drop(black_box(run_upstream()))),
            Some(measure(case.times, || drop(black_box(run_fork(&known))))),
        );
    }

    // Each event is an execution of its own, and a response.
    const EVENTS: &str = "subscription { held { a b c } }";
    let (ours, theirs) = (
        turbo::events().finish().unwrap(),
        upstream::events().finish(),
    );
    let run_ours = || {
        let events = ours.execute_stream(EVENTS).map(turbo::write);
        runtime.block_on(events.collect::<Vec<_>>())
    };
    let run_theirs = || {
        let events = theirs.execute_stream(EVENTS).map(upstream::write);
        runtime.block_on(events.collect::<Vec<_>>())
    };
    assert_eq!(run_ours().len(), 100);
    assert_eq!(run_ours(), run_theirs());
    print(
        "a subscription of 100 events",
        measure(200, || drop(black_box(run_ours()))),
        measure(200, || drop(black_box(run_theirs()))),
        None,
    );

    // What every tool asks for when it starts. The spaces make a text that is new.
    let (ours, theirs) = (turbo::wide(500), upstream::wide(500));
    let count = Cell::new(0);
    for (name, spaces) in [("the first time", 1), ("again", 0)] {
        let query = || {
            count.set((count.get() + spaces) % 1000);
            format!("{}{:2$}", queries::INTROSPECTION, "", count.get())
        };
        let run_ours = || turbo::write(runtime.block_on(ours.execute(query())));
        let run_theirs = || upstream::write(runtime.block_on(theirs.execute(query())));
        let name = format!("introspection of 500 types, {name}, {} B", run_ours().len());
        print(
            &name,
            measure(10, || drop(black_box(run_ours()))),
            measure(10, || drop(black_box(run_theirs()))),
            None,
        );
    }

    // Only the writing, of which this library has done most in the execution.
    let big = "{ big { a b c d e f g h i j } }";
    let ours = runtime.block_on(fork.execute(turbo::request(big, &json!({}))));
    let theirs = runtime.block_on(upstream.execute(upstream::request(big, &json!({}))));
    print(
        "only writing the 1 MB",
        measure(20, || drop(black_box(ours.to_json()))),
        measure(20, || drop(black_box(serde_json::to_vec(&theirs).unwrap()))),
        None,
    );
    print(
        "building the schema",
        measure(50, || drop(black_box(turbo::schema(false)))),
        measure(50, || drop(black_box(upstream::schema(false)))),
        None,
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [] => compare(),
        ["http"] => http::compare(),
        ["http", "turbo"] => http::run(turbo::router(turbo::schema(true))),
        ["http", "turbo-cache"] => {
            http::run(turbo::router(turbo::schema_with_cache()));
        }
        ["http", "upstream"] => http::run(upstream::router(upstream::schema(true))),
        _ => eprintln!("versus [http]"),
    }
}
