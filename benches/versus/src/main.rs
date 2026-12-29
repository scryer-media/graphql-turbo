// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! This library next to async-graphql, with one schema and the same requests.
//!
//! ```sh
//! cd benches/versus
//! cargo run --release                 # instructions, allocations and time
//! cargo run --release -- http         # requests per second over HTTP
//! cargo run --release -- heavy        # large requests, and how they grow
//! cargo run --release -- heavy union  # those with this in the name
//! cargo run --release -- stack        # how much stack a deep request takes
//! ```
//!
//! A case is all that a server does for a request once it has the query: run it
//! and write the response as JSON. Instructions are counted on macOS only. The peak is the
//! most that is allocated at once, beyond what was before the case.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    future::Future,
    hint::black_box,
    pin::Pin,
    sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
    task::{Context, Poll},
    time::Instant,
};

use futures_util::StreamExt;
use serde_json::{Value, json};

mod heavy;
mod http;
#[path = "../../../tests/support/instructions.rs"]
mod instructions;
mod names;
mod queries;
mod stack;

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

    /// One call for all rows.
    #[derive(SimpleObject)]
    #[graphql(complex)]
    pub struct Together {
        id: i32,
    }

    #[ComplexObject]
    impl Together {
        #[graphql(batch)]
        async fn twice(rows: &[&Self]) -> Vec<i32> {
            crate::Once::default().await;
            rows.iter().map(|row| row.id * 2).collect()
        }
    }

    pub mod heavy {
        use std::{
            sync::{Arc, Mutex},
            task::{Context as Task, Poll},
        };

        use library::{
            http::{
                RequestHead, WebSocketConnection, WebSocketOptions, WsClosed, WsFrame, WsMessage,
                WsTransport,
            },
            runtime::Runtime,
        };

        include!("heavy_schema.rs");

        fn options() -> library::http::RequestOptions {
            library::http::RequestOptions::default()
        }

        fn finished<Q, M, S>(schema: SchemaBuilder<Q, M, S>) -> Schema<Q, M, S>
        where
            Q: ObjectType + 'static,
            M: ObjectType + 'static,
            S: SubscriptionType + 'static,
        {
            schema.finish().unwrap()
        }

        pub fn write_batch(response: BatchResponse) -> Vec<u8> {
            response.into_json_text()
        }

        /// Sends these messages and waits for the end of the operation in them.
        pub async fn socket(schema: &Heavy, messages: Vec<Vec<u8>>) -> (usize, Vec<u8>) {
            let protocol = ("sec-websocket-protocol", "graphql-transport-ws");
            let head = RequestHead::new("GET", "", [protocol]);
            let options = WebSocketOptions::default()
                .connection_init_timeout(None)
                .keepalive_interval(None)
                .write_timeout(None);
            let received = Arc::default();
            let client = Client {
                messages: messages.into_iter(),
                received: Arc::clone(&received),
            };
            let here = crate::Here::default;
            WebSocketConnection::new(schema.clone(), options.accept(&head).unwrap())
                .serve(client, &Runtime::new(here(), here()))
                .await;
            let (size, last) = std::mem::take(&mut *received.lock().unwrap());
            (size, last.into_bytes())
        }

        /// The socket of a client that takes everything, and goes once its operation is done.
        struct Client {
            messages: std::vec::IntoIter<Vec<u8>>,
            /// How much came, and the last message.
            received: Arc<Mutex<(usize, String)>>,
        }

        impl WsTransport for Client {
            fn poll_next(&mut self, _: &mut Task<'_>) -> Poll<Option<WsFrame>> {
                match self.messages.next() {
                    Some(message) => Poll::Ready(Some(WsFrame::Message(message.into()))),
                    None => Poll::Pending,
                }
            }

            fn poll_ready(&mut self, _: &mut Task<'_>) -> Poll<Result<(), WsClosed>> {
                Poll::Ready(Ok(()))
            }

            fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
                let text = message.into_text().ok_or(WsClosed)?;
                if text.contains("\"complete\"") {
                    return Err(WsClosed);
                }
                let mut received = self.received.lock().unwrap();
                *received = (received.0 + text.len(), text);
                Ok(())
            }

            fn poll_flush(&mut self, _: &mut Task<'_>) -> Poll<Result<(), WsClosed>> {
                Poll::Ready(Ok(()))
            }

            /// It counts whole messages.
            fn takes_parts(&self) -> bool {
                false
            }
        }
    }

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

    /// It has no such calls, so each row has its own.
    #[derive(SimpleObject)]
    #[graphql(complex)]
    pub struct Together {
        id: i32,
    }

    #[ComplexObject]
    impl Together {
        async fn twice(&self) -> i32 {
            crate::Once::default().await;
            self.id * 2
        }
    }

    pub mod heavy {
        include!("heavy_schema.rs");

        fn options() -> library::http::MultipartOptions {
            library::http::MultipartOptions::default()
        }

        fn finished<Q, M, S>(schema: SchemaBuilder<Q, M, S>) -> Schema<Q, M, S>
        where
            Q: ObjectType + 'static,
            M: ObjectType + 'static,
            S: SubscriptionType + 'static,
        {
            schema.finish()
        }

        pub fn write_batch(response: BatchResponse) -> Vec<u8> {
            serde_json::to_vec(&response).unwrap()
        }

        /// Sends these messages and waits for the end of the operation in them.
        pub async fn socket(schema: &Heavy, messages: Vec<Vec<u8>>) -> (usize, Vec<u8>) {
            let messages = stream::iter(messages).chain(stream::pending());
            let protocol = library::http::WebSocketProtocols::GraphQLWS;
            let socket = library::http::WebSocket::new(schema.clone(), messages, protocol);
            let mut socket = Box::pin(socket);
            let (mut size, mut last) = (0, String::new());
            while let Some(library::http::WsMessage::Text(text)) = socket.next().await {
                if text.contains("\"complete\"") {
                    break;
                }
                size += text.len();
                last = text;
            }
            (size, last.into_bytes())
        }
    }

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

/// Whether what is allocated at once is counted, which takes some instructions.
static WATCHED: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

/// So many bytes more, or less.
fn live(change: i64) {
    if WATCHED.load(Relaxed) {
        let live = LIVE.fetch_add(change, Relaxed) + change;
        PEAK.fetch_max(live, Relaxed);
    }
}

/// The most that is allocated at once in `run`, without what was there before it.
fn peak(run: impl FnOnce()) -> u64 {
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    WATCHED.store(true, Relaxed);
    run();
    WATCHED.store(false, Relaxed);
    PEAK.load(Relaxed) as u64
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: the system's allocator does it all.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        live(layout.size() as i64);
        // SAFETY: as the caller promised.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        live(-(layout.size() as i64));
        // SAFETY: as the caller promised.
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size.saturating_sub(layout.size()) as u64, Relaxed);
        live(size as i64 - layout.size() as i64);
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
    /// The most bytes at once.
    peak: u64,
}

/// What one call of `run` takes, the least of several rounds.
fn measure(times: u32, mut run: impl FnMut()) -> Cost {
    for _ in 0..times.div_ceil(4) {
        run();
    }
    measure_rounds(5, times, run)
}

fn measure_rounds(rounds: u32, times: u32, mut run: impl FnMut()) -> Cost {
    let mut best = Cost {
        instructions: u64::MAX,
        allocations: u64::MAX,
        bytes: u64::MAX,
        nanos: u64::MAX,
        peak: 0,
    };
    for _ in 0..rounds {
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
    best.peak = peak(run);
    best
}

/// `response` is how many bytes that has.
fn print(name: &str, response: usize, fork: Cost, upstream: Cost, known: Option<Cost>) {
    let ratio = |of: fn(Cost) -> u64| of(upstream) as f64 / of(fork).max(1) as f64;
    let known = known.map_or(String::new(), |known| {
        format!(
            "{} ({:.2}x)",
            known.instructions,
            upstream.instructions as f64 / known.instructions as f64
        )
    });
    println!(
        "| {name} | {} | {} | {:.2}x | {} | {} | {:.2}x | {} | {} | {:.2}x | {:.1} | {:.1} | {:.2}x | {} | {} | {:.2}x | {:.1} | {:.1} | {known} |",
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
        fork.peak,
        upstream.peak,
        ratio(|cost| cost.peak),
        fork.peak as f64 / response as f64,
        upstream.peak as f64 / response as f64,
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
         | bytes: turbo | upstream | ratio | us: turbo | upstream | ratio \
         | peak bytes: turbo | upstream | ratio | of the response: turbo | upstream \
         | turbo, query kept |"
    );
    println!("|{}", "---|".repeat(19));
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
            answers[0].len(),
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
        run_ours().iter().map(Vec::len).sum(),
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
        let size = run_ours().len();
        print(
            &format!("introspection of 500 types, {name}, {size} B"),
            size,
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
        ours.to_json().len(),
        measure(20, || drop(black_box(ours.to_json()))),
        measure(20, || drop(black_box(serde_json::to_vec(&theirs).unwrap()))),
        None,
    );
    print(
        "building the schema",
        turbo::schema(false).sdl().len(),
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
        ["heavy"] => heavy::compare(""),
        ["heavy", part] => heavy::compare(part),
        ["stack"] => stack::compare(),
        ["http"] => http::compare(),
        ["http", "turbo"] => http::run(turbo::router(turbo::schema(true))),
        ["http", "turbo-cache"] => {
            http::run(turbo::router(turbo::schema_with_cache()));
        }
        ["http", "upstream"] => http::run(upstream::router(upstream::schema(true))),
        _ => eprintln!("versus [http | heavy [<part of a name>] | stack]"),
    }
}
