// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the servers of `cargo xtask apollo` serve: one schema, once of Rust types and once
//! built at run time. The tests hold for both.
//!
//! What a resolver waits for is a gate with a name, which a test opens. An example can be
//! built with the feature `incremental-delivery` and without it.

mod dynamic_schema;
mod static_schema;

use std::{
    collections::HashMap,
    error::Error,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use futures_util::{AsyncReadExt, Stream, future::BoxFuture, stream};
use graphql_turbo::{
    AnyExecutor, Context, Data, LimitMode, Response, Result, ServerError, Upload, UploadValue,
    Value,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextExecute},
    http::{
        MultipartOptions, MultipartResponseOptions, RequestOptions, Shutdown, WebSocketOptions,
    },
};
use tokio::sync::watch;

/// The length of a response that the schema `limited` allows. Two of the texts `long` fit,
/// and three do not.
const LIMIT: usize = 25_000;

/// The most items that a list has.
const MOST: i32 = 1_000;

/// How many nodes the pages have together.
const IN_PAGES: i32 = 7;

/// The limits of the schema `strict`.
const STRICT_DEPTH: usize = 5;
const STRICT_COMPLEXITY: usize = 20;
const STRICT_INPUT_VALUES: usize = 10;

/// Whether each gate is open. A resolver that waits at one has a receiver of it.
#[derive(Clone, Default)]
pub struct Gates(Arc<Mutex<HashMap<String, watch::Sender<bool>>>>);

impl Gates {
    fn with<T>(&self, name: &str, act: impl FnOnce(&watch::Sender<bool>) -> T) -> T {
        let mut gates = self.0.lock().expect("no thread panics with the lock");
        act(gates.entry(name.to_owned()).or_default())
    }

    pub fn open(&self, name: &str) {
        self.with(name, |gate| gate.send_replace(true));
    }

    /// How many resolvers wait at a gate.
    pub fn running(&self, name: &str) -> usize {
        self.with(name, watch::Sender::receiver_count)
    }

    /// Waits at the gate that a field with the argument `gate` has for one object.
    async fn wait(&self, name: &str, id: i32) -> Result<()> {
        let mut gate = self.with(&format!("{name}-{id}"), watch::Sender::subscribe);
        gate.wait_for(|is_open| *is_open).await?;
        Ok(())
    }

    /// The numbers up to `to`, each once the gate `{name}-{number}` is open. The gate `name`
    /// has the subscription as one that waits for as long as it runs.
    fn ticks(&self, name: String, to: i32) -> impl Stream<Item = i32> + use<> {
        let running = self.with(&name, watch::Sender::subscribe);
        stream::unfold(
            (self.clone(), name, running, 1),
            move |(gates, name, running, n)| async move {
                if n > to {
                    return None;
                }
                gates.wait(&name, n).await.ok()?;
                Some((n, (gates, name, running, n + 1)))
            },
        )
    }

    /// Long texts without an end. The gate `name` has the subscription as `ticks` says.
    fn flood(&self, name: &str) -> impl Stream<Item = String> + use<> {
        let running = self.with(name, watch::Sender::subscribe);
        stream::unfold(running, |running| async {
            Some(("x".repeat(64 * 1024), running))
        })
    }
}

/// What the requests change: the names of nodes, and how often something was asked for.
#[derive(Clone, Default)]
struct Store(Arc<Mutex<Stored>>);

#[derive(Default)]
struct Stored {
    names: HashMap<i32, String>,
    counts: HashMap<String, i32>,
}

impl Store {
    fn with<T>(&self, act: impl FnOnce(&mut Stored) -> T) -> T {
        act(&mut self.0.lock().expect("no thread panics with the lock"))
    }

    fn name(&self, id: i32) -> String {
        let name = self.with(|stored| stored.names.get(&id).cloned());
        name.unwrap_or_else(|| format!("node {id}"))
    }

    fn rename(&self, id: i32, name: String) {
        self.with(|stored| stored.names.insert(id, name));
    }

    /// One more each time.
    fn count(&self, name: String) -> i32 {
        self.with(|stored| {
            let count = stored.counts.entry(name).or_default();
            *count += 1;
            *count
        })
    }
}

/// What the largest file for `/small-uploads` has, and how many files a request to it has.
const SMALL_FILE: usize = 1_000;
const FEW_FILES: usize = 2;

/// The limits of `/ws-strict`: how long a message is, and how many operations run at once.
const SMALL_MESSAGE: usize = 1_000;
const FEW_OPERATIONS: usize = 3;

/// Who the client of a WebSocket says that it is.
struct Who(String);

/// Takes the `name` in the payload of a client, and none that says `refuse`.
fn who(payload: &Value) -> Result<Data> {
    let mut data = Data::default();
    if let Value::Object(payload) = payload {
        if payload.contains_key("refuse") {
            return Err("this client is refused".into());
        }
        if let Some(Value::String(name)) = payload.get("name") {
            data.insert(Who(name.clone()));
        }
    }
    Ok(data)
}

/// A file that came, and which one of the request it is.
struct Received {
    file: usize,
    value: UploadValue,
}

impl Received {
    fn new(upload: Upload, ctx: &Context<'_>) -> Result<Self> {
        let value = upload.value(ctx)?;
        Ok(Self {
            file: upload.0,
            value,
        })
    }

    /// All bytes, as hexadecimal digits.
    async fn content(&self) -> Result<String> {
        let mut bytes = Vec::new();
        let mut reader = std::pin::pin!(self.value.clone().into_async_read());
        reader.read_to_end(&mut bytes).await?;
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

/// An extension that runs an operation and gives an error in place of what came of it.
struct Withhold;

impl ExtensionFactory for Withhold {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

impl Extension for Withhold {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            next.run(ctx, operation_name).await;
            Response::from_errors(vec![ServerError::new("withheld", None)])
        })
    }
}

/// How many requests with GraphQL a server works on that it has not begun to answer.
#[derive(Clone, Default)]
pub struct Busy(Arc<AtomicUsize>);

/// One request that a server works on, until this is dropped.
pub struct Working(Busy);

impl Busy {
    pub fn enter(&self) -> Working {
        self.0.fetch_add(1, Ordering::Relaxed);
        Working(self.clone())
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        let Self(busy) = self;
        busy.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How many requests with GraphQL came.
#[derive(Clone, Default)]
pub struct Requests(Arc<AtomicUsize>);

impl Requests {
    pub fn add(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// One of the two schemas, below a path of its own.
#[derive(Clone)]
pub struct Place {
    pub path: &'static str,
    pub gates: Gates,
    pub requests: Requests,
    pub busy: Busy,
    schemas: Schemas,
    /// Ends the WebSockets of `/ws-stops` once their operations are done.
    stops: Shutdown,
    /// Ends those of `/ws-ends` at once.
    ends: Shutdown,
    /// Ends the operations of `/parts-end` at once.
    parts_end: Shutdown,
}

/// The schemas of one kind.
#[derive(Clone)]
struct Schemas {
    usual: AnyExecutor,
    /// With a limit for the length of a response.
    limited: AnyExecutor,
    /// With low limits for what a request asks for.
    strict: AnyExecutor,
    /// With the extension [`Withhold`].
    withheld: AnyExecutor,
}

impl Place {
    /// The paths with GraphQL, and what is there.
    pub fn routes(&self) -> [(&'static str, AnyExecutor, RequestOptions); 9] {
        let options = RequestOptions::default;
        let parts = |parts| options().multipart_response(parts);
        let times = MultipartResponseOptions::default;
        let Schemas {
            usual,
            limited,
            strict,
            withheld,
        } = &self.schemas;
        [
            ("/graphql", usual.clone(), options()),
            ("/limited", limited.clone(), options()),
            ("/strict", strict.clone(), options()),
            ("/withheld", withheld.clone(), options()),
            ("/batches-of-3", usual.clone(), options().max_batch_size(3)),
            (
                "/small-uploads",
                usual.clone(),
                options().multipart(
                    MultipartOptions::default()
                        .max_file_size(SMALL_FILE)
                        .max_num_files(FEW_FILES),
                ),
            ),
            (
                "/keepalive",
                usual.clone(),
                parts(times().keepalive_interval(Duration::from_millis(20))),
            ),
            (
                "/write-timeout",
                usual.clone(),
                parts(times().write_timeout(Duration::from_millis(100))),
            ),
            (
                "/parts-end",
                usual.clone(),
                options().shutdown(&self.parts_end),
            ),
        ]
    }
}

impl Place {
    /// The paths with WebSockets.
    pub fn web_sockets(&self) -> [(&'static str, AnyExecutor, WebSocketOptions); 5] {
        let options = || {
            WebSocketOptions::default().on_connection_init(|payload| async move { who(&payload) })
        };
        let usual = || self.schemas.usual.clone();
        [
            ("/ws", usual(), options()),
            (
                "/ws-strict",
                usual(),
                options()
                    .max_frame_size(SMALL_MESSAGE)
                    .max_operations(FEW_OPERATIONS),
            ),
            (
                "/ws-keepalive",
                usual(),
                options().keepalive_interval(Duration::from_millis(50)),
            ),
            ("/ws-stops", usual(), options().shutdown(&self.stops)),
            ("/ws-ends", usual(), options().shutdown(&self.ends)),
        ]
    }

    /// Stops the WebSockets of `/ws-stops` and `/ws-ends`, as a server does that ends.
    pub fn stop(&self) {
        drop(self.stops.close(Duration::from_secs(3_600)));
        drop(self.ends.close(Duration::ZERO));
    }

    /// Stops the operations of `/parts-end` whose clients take the responses in parts.
    pub fn stop_parts(&self) {
        drop(self.parts_end.close(Duration::ZERO));
    }
}

/// The limits for a request with this in its header `x-limits`.
pub fn limit_mode(header: Option<&[u8]>) -> LimitMode {
    match header {
        Some(b"safe-max") => LimitMode::SafeMax,
        _ => LimitMode::Strict,
    }
}

pub fn places() -> Result<[Place; 2], Box<dyn Error>> {
    let place = |path, gates, schemas| Place {
        path,
        gates,
        requests: Requests::default(),
        busy: Busy::default(),
        stops: Shutdown::default(),
        ends: Shutdown::default(),
        parts_end: Shutdown::default(),
        schemas,
    };
    let (one, other) = (Gates::default(), Gates::default());
    let schemas = (
        static_schema::schemas(&one)?,
        dynamic_schema::schemas(&other)?,
    );
    Ok([
        place("/static", one, schemas.0),
        place("/dynamic", other, schemas.1),
    ])
}

/// Ends the program when its standard input ends, so also when the tests crash.
pub fn end_with_input() {
    thread::spawn(|| {
        // Whatever becomes of it, there is nobody left to serve.
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        std::process::exit(0);
    });
}

/// The numbers of the objects in a list.
fn numbers(count: i32) -> impl Iterator<Item = i32> {
    1..=count.clamp(0, MOST)
}

fn long() -> String {
    "x".repeat(10_000)
}

/// A text `times` times, up to 8 MiB.
fn repeated(text: &str, times: i32) -> String {
    let most = 8 * 1024 * 1024 / text.len().max(1);
    text.repeat(usize::try_from(times).unwrap_or(0).min(most))
}

/// Whether a text is a time, as far as the tests need it.
fn is_time(text: &str) -> bool {
    text.len() == 20 && text.is_ascii() && &text[10..11] == "T" && text.ends_with('Z')
}

/// The number of the object that has this name at first.
fn node_of_name(name: &str) -> Result<i32> {
    let number = name.strip_prefix("node ").and_then(|id| id.parse().ok());
    number.ok_or_else(|| "there is no such node".into())
}
