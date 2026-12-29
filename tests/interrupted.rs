// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A request that nobody waits for any more, and one in which something panics,
//! leave nothing behind that a later one could notice.

#![cfg(feature = "resolvers")]

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

use std::{
    future::{Future, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, Ordering},
    },
    task::{Context as Task, Poll, Waker},
};

use futures_util::{
    FutureExt,
    stream::{self, Stream, StreamExt},
};
use graphql_turbo::{
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextResolve, NextValidation,
        ResolveInfo,
    },
    futures_util::future::BoxFuture,
    http::WebSocketProtocols,
    *,
};

/// How many values there are.
#[derive(Clone, Default)]
struct Live(Arc<AtomicIsize>);

impl Live {
    fn item(&self) -> Item {
        self.0.fetch_add(1, Ordering::Relaxed);
        Item(self.clone())
    }

    fn assert_none(&self, what: &str) {
        assert_eq!(self.0.load(Ordering::Relaxed), 0, "{what}");
    }
}

struct Item(Live);

impl Drop for Item {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What was done, in its order.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, what: impl Into<String>) {
        self.0.lock().unwrap().push(what.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// Is there after it was asked for this many times.
async fn turns(count: i32) {
    let mut left = count;
    poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(());
        }
        left -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// Text that panics where it is read or written, if it says so.
struct Touchy(String);

#[Scalar]
impl ScalarType for Touchy {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => {
                assert!(text != "in", "asked to");
                Ok(Self(text))
            }
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        assert!(self.0 != "out", "asked to");
        Value::String(self.0.clone())
    }
}

fn refuse(_: &Context<'_>) -> Result<()> {
    panic!("asked to")
}

#[Object]
impl Item {
    async fn text(&self) -> String {
        "text".to_string()
    }

    async fn item(&self) -> Item {
        self.0.item()
    }

    async fn later(&self, turns: i32) -> Item {
        let held = self.0.item();
        crate::turns(turns).await;
        drop(held);
        self.0.item()
    }

    async fn list(&self, turns: i32) -> Vec<Item> {
        let items = (0..3).map(|_| self.0.item()).collect();
        crate::turns(turns).await;
        items
    }

    async fn panics(&self, turns: i32) -> Item {
        let _held = self.0.item();
        crate::turns(turns).await;
        panic!("asked to")
    }

    #[graphql(guard = "refuse")]
    async fn guarded(&self) -> i32 {
        1
    }

    async fn touchy(&self, text: Touchy) -> Touchy {
        text
    }

    async fn header(&self, ctx: &Context<'_>) -> bool {
        // The name is none, which the map of the headers panics about.
        ctx.insert_http_header("not a name", "value");
        true
    }

    async fn number(&self, number: i64) -> i64 {
        number
    }
}

struct Query(Live);

#[Object]
impl Query {
    async fn item(&self) -> Item {
        self.0.item()
    }

    async fn maybe(&self) -> Option<Item> {
        Some(self.0.item())
    }
}

struct Mutation(Live);

#[Object]
impl Mutation {
    async fn write(&self, ctx: &Context<'_>, name: String, turns: i32) -> Item {
        let log = ctx.data_unchecked::<Log>();
        log.add(format!("{name} begins"));
        let _held = self.0.item();
        crate::turns(turns).await;
        log.add(format!("{name} ends"));
        self.0.item()
    }

    async fn panics(&self, ctx: &Context<'_>) -> i32 {
        ctx.data_unchecked::<Log>().add("panics");
        panic!("asked to")
    }
}

struct Subscription(Live);

#[Subscription]
impl Subscription {
    async fn items(&self, turns: i32) -> impl Stream<Item = Item> {
        let live = self.0.clone();
        let held = live.item();
        crate::turns(turns).await;
        stream::iter(0..3).then(move |_| {
            let item = held.0.item();
            async move {
                crate::turns(turns).await;
                item
            }
        })
    }

    async fn panics(&self, turns: i32) -> impl Stream<Item = Item> {
        let live = self.0.clone();
        stream::once(async move {
            let _held = live.item();
            crate::turns(turns).await;
            panic!("asked to")
        })
    }
}

/// Notes what goes through it.
struct Noting;

impl ExtensionFactory for Noting {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Noting)
    }
}

impl Extension for Noting {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let log = ctx.data_unchecked::<Log>();
            log.add("execute");
            let response = next.run(ctx, operation_name).await;
            log.add("executed");
            response
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let is_write = info.name == "write";
            let log = ctx.data_unchecked::<Log>();
            if is_write {
                log.add("resolve");
            }
            let result = next.run(ctx, info).await;
            if is_write {
                log.add("resolved");
            }
            result
        })
    }
}

type TestSchema = Schema<Query, Mutation, Subscription>;

fn schema(
    build: impl FnOnce(
        SchemaBuilder<Query, Mutation, Subscription>,
    ) -> SchemaBuilder<Query, Mutation, Subscription>,
) -> (TestSchema, Live, Log) {
    let (live, log) = (Live::default(), Log::default());
    let builder = Schema::build(
        Query(live.clone()),
        Mutation(live.clone()),
        Subscription(live.clone()),
    )
    .data(log.clone())
    .document_cache(DocumentCacheOptions::default())
    .limit_response_bytes(64 * 1024);
    (build(builder).finish().unwrap(), live, log)
}

/// Asks at most `polls` times.
fn poll_for<T>(future: impl Future<Output = T>, polls: usize) -> Option<T> {
    let mut future = pin!(future);
    let mut task = Task::from_waker(Waker::noop());
    (0..polls).find_map(|_| match future.as_mut().poll(&mut task) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    })
}

/// Calls `run` with 0, 1, 2 and so on polls until it had enough of them.
fn sweep(what: &str, mut run: impl FnMut(usize) -> bool) -> usize {
    (0..200)
        .find(|polls| run(*polls))
        .unwrap_or_else(|| panic!("{what} never ends"))
}

fn text(response: &Response) -> String {
    serde_json::to_string(response).unwrap()
}

const QUERIES: &[&str] = &[
    "{ item { a: later(turns: 3) { text } b: later(turns: 1) { item { text } } list(turns: 2) { later(turns: 1) { text } } } }",
    "query($n: Int! = 2) { item { list(turns: $n) { list(turns: 1) { text } } touchy(text: \"a\") number(number: 7) } }",
    // `item` cannot be null, and what waits next to what fails is dropped.
    "{ maybe { later(turns: 1) { text } number(number: 1) } item { later(turns: 9) { text } } }",
];

#[test]
fn a_query_that_is_dropped() {
    // A small limit ends the response in the middle.
    for limit in [64 * 1024, 40] {
        for noting in [false, true] {
            let (schema, live, _) = schema(|builder| {
                let builder = builder.limit_response_bytes(limit);
                if noting {
                    builder.extension(Noting)
                } else {
                    builder
                }
            });
            for query in QUERIES {
                let expected = text(&poll_for(schema.execute(*query), 200).unwrap());
                assert_eq!(expected.contains("errors"), limit == 40, "{expected}");
                live.assert_none(query);
                let polls = sweep(query, |polls| {
                    let response = poll_for(schema.execute(*query), polls);
                    live.assert_none(query);
                    // The next one on the same schema.
                    let next = poll_for(schema.execute(*query), 200).unwrap();
                    assert_eq!(text(&next), expected, "after {polls} polls");
                    response.is_some()
                });
                assert!(polls > 1);
            }
        }
    }
}

const WRITES: &str = "mutation { a: write(name: \"a\", turns: 2) { later(turns: 1) { text } } \
    b: write(name: \"b\", turns: 0) { text } c: write(name: \"c\", turns: 1) { text } }";

#[test]
fn a_mutation_that_is_dropped() {
    for noting in [false, true] {
        let (schema, live, log) = schema(|builder| match noting {
            true => builder.extension(Noting),
            false => builder,
        });
        let expected = text(&poll_for(schema.execute(WRITES), 200).unwrap());
        let all = log.take();
        let writes: Vec<&str> = match noting {
            true => ["a", "b", "c"]
                .iter()
                .flat_map(|_| ["resolve", " begins", " ends", "resolved"])
                .collect(),
            false => [" begins", " ends"].repeat(3),
        };
        let kinds: Vec<&str> = all
            .iter()
            .map(|line| line.trim_start_matches(['a', 'b', 'c']))
            .filter(|line| !line.starts_with("execute"))
            .collect();
        assert_eq!(kinds, writes, "{all:?}");
        let mut seen = 0;
        sweep(WRITES, |polls| {
            let response = poll_for(schema.execute(WRITES), polls);
            // What was done is the beginning of what is done, so nothing was
            // begun after the drop, and nothing before its turn.
            let done = log.take();
            assert!(all.starts_with(&done), "{polls}: {done:?} of {all:?}");
            assert!(done.len() >= seen);
            seen = done.len();
            live.assert_none("write");
            response.is_some_and(|response| {
                assert_eq!(text(&response), expected);
                assert_eq!(done, all);
                true
            })
        });
    }
}

#[test]
fn a_batch_that_is_dropped() {
    let (schema, live, log) = schema(|builder| builder.extension(Noting));
    let request = || {
        BatchRequest::Batch(vec![
            WRITES.into(),
            QUERIES[0].into(),
            WRITES.replace("name: \"", "name: \"2").into(),
        ])
    };
    let writes = |log: Vec<String>, second: bool| -> Vec<String> {
        log.into_iter()
            .filter(|line| line.ends_with(" begins") || line.ends_with(" ends"))
            .filter(|line| line.starts_with('2') == second)
            .collect()
    };
    let expected = serde_json::to_string(&poll_for(schema.execute_batch(request()), 200)).unwrap();
    let all = log.take();
    sweep("a batch", |polls| {
        let response = poll_for(schema.execute_batch(request()), polls);
        let done = log.take();
        for second in [false, true] {
            let all = writes(all.clone(), second);
            assert_eq!(all.len(), 6);
            assert!(all.starts_with(&writes(done.clone(), second)));
        }
        live.assert_none("a batch");
        response.is_some_and(|response| {
            assert_eq!(serde_json::to_string(&Some(response)).unwrap(), expected);
            true
        })
    });
}

#[test]
fn a_subscription_that_is_dropped() {
    let (schema, live, _) = schema(|builder| builder);
    let query = "subscription { items(turns: 2) { later(turns: 1) { text } } }";
    let polls = sweep(query, |polls| {
        let responses = schema
            .execute_stream(query)
            .map(|response| text(&response))
            .collect::<Vec<_>>();
        let done = poll_for(responses, polls);
        live.assert_none(query);
        done.is_some_and(|responses| {
            let expected = r#"{"data":{"items":{"later":{"text":"text"}}}}"#;
            assert_eq!(responses, [expected; 3]);
            true
        })
    });
    assert!(polls > 8);
}

const START: &[&str] = &[
    r#"{"type":"connection_init"}"#,
    r#"{"type":"subscribe","id":"1","payload":{"query":"subscription { items(turns: 2) { text } }"}}"#,
    r#"{"type":"subscribe","id":"2","payload":{"query":"subscription { items(turns: 1) { later(turns: 3) { text } } }"}}"#,
    r#"{"type":"subscribe","id":"3","payload":{"query":"{ item { list(turns: 4) { text } } }"}}"#,
];

#[test]
fn a_connection_that_is_dropped() {
    let (schema, live, _) = schema(|builder| builder);
    let polls = sweep("a connection", |polls| {
        let messages = stream::iter(START).chain(stream::pending());
        // An ack, 3 + 3 + 1 responses, and the end of each.
        let messages = Socket::new(
            schema.clone(),
            messages,
            WebSocketProtocols::GraphqlTransportWs,
        )
        .take(1 + 7 + 3)
        .count();
        let done = poll_for(messages, polls);
        live.assert_none("a connection");
        done.is_some_and(|count| {
            assert_eq!(count, 11);
            true
        })
    });
    assert!(polls > 4);
}

/// Runs what panics, without the message of each.
fn panics<T>(run: impl FnOnce() -> T) {
    assert!(catch_unwind(AssertUnwindSafe(run)).is_err());
}

const PANICS: &[&str] = &[
    "{ item { panics(turns: 0) { text } } }",
    "{ item { a: later(turns: 3) { text } panics(turns: 1) { text } b: list(turns: 1) { text } } }",
    "{ item { list(turns: 1) { a: later(turns: 2) { text } panics(turns: 1) { text } } later(turns: 5) { text } } }",
    "{ maybe { later(turns: 1) { panics(turns: 0) { text } } } item { later(turns: 9) { text } } }",
    "{ item { later(turns: 1) { text } guarded } }",
    "{ item { a: touchy(text: \"in\") later(turns: 1) { text } } }",
    "{ item { later(turns: 1) { a: touchy(text: \"out\") text } } }",
    "{ item { header } }",
    "mutation { a: write(name: \"a\", turns: 1) { text } panics c: write(name: \"c\", turns: 0) { text } }",
];

#[test]
fn a_panic_is_that_of_one_request() {
    std::panic::set_hook(Box::new(|_| {}));
    for noting in [false, true] {
        // With rules of its own, which each argument makes those of the thread.
        let (schema, live, log) = schema(|builder| {
            let builder = builder.int_width(IntWidth::Bits64);
            match noting {
                true => builder.extension(Noting),
                false => builder,
            }
        });
        let (other, ..) = self::schema(|builder| builder);
        let expected: Vec<String> = QUERIES
            .iter()
            .map(|query| text(&poll_for(schema.execute(*query), 200).unwrap()))
            .collect();
        let round = || {
            for query in PANICS {
                panics(|| poll_for(schema.execute(*query), 200));
                live.assert_none(query);
                assert!(!log.take().contains(&"c begins".to_string()));

                // The rules of the other schema are not those of the first.
                let long = "{ item { number(number: 5000000000) } }";
                let response = poll_for(schema.execute(long), 200).unwrap();
                assert_eq!(
                    text(&response),
                    r#"{"data":{"item":{"number":5000000000}}}"#
                );
                let response = poll_for(other.execute(long), 200).unwrap();
                assert_eq!(response.errors.len(), 1, "{query}");

                for (query, expected) in QUERIES.iter().zip(&expected) {
                    let response = poll_for(schema.execute(*query), 200).unwrap();
                    assert_eq!(&text(&response), expected);
                }
                live.assert_none(query);
            }

            panics(|| {
                poll_for(
                    schema.execute_batch(BatchRequest::Batch(
                        PANICS.iter().map(|query| Request::new(*query)).collect(),
                    )),
                    200,
                )
            });
            live.assert_none("a batch");

            let query = "subscription { panics(turns: 1) { text } }";
            panics(|| poll_for(schema.execute_stream(query).count(), 200));
            live.assert_none(query);
            let query = "subscription { items(turns: 1) { panics(turns: 1) { text } } }";
            panics(|| poll_for(schema.execute_stream(query).count(), 200));
            live.assert_none(query);

            let message =
                format!(r#"{{"type":"subscribe","id":"4","payload":{{"query":"{query}"}}}}"#);
            let messages = stream::iter(START.iter().map(|text| text.to_string()))
                .chain(stream::iter([message]))
                .chain(stream::pending());
            panics(|| {
                let connection = Socket::new(
                    schema.clone(),
                    messages,
                    WebSocketProtocols::GraphqlTransportWs,
                );
                poll_for(connection.count(), 200)
            });
            live.assert_none("a connection");
            log.take();
        };
        // What the caches and the thread keep is there after a few.
        (0..3).for_each(|_| round());
        let start = counting::Start::now();
        (0..100).for_each(|_| round());
        // The thread keeps memory for the next futures, of the sizes that were last, but
        // no more than this. What a round leaves behind would be there 100 times.
        let kept = start.cost().kept;
        assert!(kept.abs() <= 4096, "{kept}");
    }
    drop(std::panic::take_hook());
}

/// Makes an error of a panic, as a service that wants an answer in any case does.
struct Catching;

impl ExtensionFactory for Catching {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Catching)
    }
}

impl Extension for Catching {
    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        // Scalars check what is in the query here.
        Box::pin(async move {
            AssertUnwindSafe(next.run(ctx))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err(vec![ServerError::new("caught", None)]))
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            AssertUnwindSafe(next.run(ctx, info))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err(ServerError::new("caught", None)))
        })
    }
}

#[test]
fn a_panic_that_is_caught_is_an_error() {
    let (schema, live, _) = schema(|builder| builder.extension(Catching));
    for query in PANICS {
        for _ in 0..2 {
            let response = poll_for(schema.execute(*query), 200).unwrap();
            let messages: Vec<&str> = response
                .errors
                .iter()
                .map(|error| error.message.as_str())
                .collect();
            assert_eq!(messages, ["caught"], "{query}");
            drop(response);
            live.assert_none(query);
        }
    }
}
