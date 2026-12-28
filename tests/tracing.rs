// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "tracing")]
//! What the extension `Tracing` tells a subscriber.

#[path = "support/counting.rs"]
#[allow(dead_code)]
mod counting;

use std::{
    fmt::Debug,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use futures_util::{FutureExt, StreamExt, stream};
use graphql_turbo::{
    extensions::{Extension, ExtensionFactory, TellOptions, Tracing},
    *,
};
use tracing::{
    Event, Level, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

/// Keeps the spans and events up to a level, each as a line.
struct Lines {
    level: Level,
    next: AtomicU64,
    lines: Arc<Mutex<Vec<String>>>,
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0 += &format!(" {}={value:?}", field.name());
    }
}

impl Lines {
    fn push(&self, line: Line) {
        self.lines.lock().unwrap().push(line.0);
    }
}

impl Subscriber for Lines {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= self.level
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let mut line = Line(span.metadata().name().to_string());
        span.record(&mut line);
        self.push(line);
        Id::from_u64(self.next.fetch_add(1, Ordering::Relaxed))
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut line = Line("later".to_string());
        values.record(&mut line);
        self.push(line);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line("event".to_string());
        event.record(&mut line);
        self.push(line);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

fn lines(level: Level, run: impl FnOnce()) -> Vec<String> {
    let lines = Arc::<Mutex<Vec<String>>>::default();
    let subscriber = Lines {
        level,
        next: AtomicU64::new(1),
        lines: lines.clone(),
    };
    tracing::subscriber::with_default(subscriber, run);
    std::mem::take(&mut *lines.lock().unwrap())
}

struct Query;

#[derive(SimpleObject)]
struct Row {
    id: i32,
}

#[Object]
impl Query {
    async fn rows(&self, name: String) -> Vec<Row> {
        assert_eq!(name, "secret");
        vec![Row { id: 1 }, Row { id: 2 }]
    }

    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("no secret")))
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn ticks(&self) -> impl futures_util::Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err(Error::new("no secret"))])
    }
}

type Built = Schema<Query, EmptyMutation, Subscription>;

fn build(extension: impl ExtensionFactory) -> Built {
    Schema::build(Query, EmptyMutation, Subscription)
        .extension(extension)
        .finish()
        .unwrap()
}

const LISTED: &str = "query Rows($name: String!) { rows(name: $name) { id } more: rows(name: \"secret\") { id } fails }";

fn run(schema: &Built) {
    let variables = Variables::from_value(value!({ "name": "secret" }));
    let response = schema.execute(Request::new(LISTED).variables(variables));
    assert_eq!(response.now_or_never().unwrap().errors.len(), 1);
}

const REQUEST: [&str; 5] = [
    "request",
    "parse",
    "validation",
    "execute operation=\"Rows\"",
    "event message=error path=\"fails\"",
];

#[test]
fn the_level_info_has_no_fields() {
    let schema = build(Tracing);
    assert_eq!(lines(Level::INFO, || run(&schema)), REQUEST);
    assert!(lines(Level::WARN, || run(&schema)).is_empty());
}

#[test]
fn the_level_debug_has_the_fields() {
    let field = |path: &str, parent: &str, ty: &str| {
        format!("field path={path} parent_type=\"{parent}\" return_type=\"{ty}\"")
    };
    let mut expected: Vec<_> = REQUEST.map(str::to_string).into();
    let mut at = 4;
    for path in ["rows", "more"] {
        expected.insert(at, field(path, "Query", "[Row!]!"));
        for idx in 0..2 {
            expected.insert(
                at + 1 + idx,
                field(&format!("{path}.{idx}"), "[Row!]", "Row!"),
            );
        }
        at += 3;
    }
    let mut found = lines(Level::TRACE, || run(&build(Tracing)));
    // The two lists run at once.
    found[4..10].sort();
    expected[4..10].sort();
    assert_eq!(found, expected);

    let scalars = build(Tracing::with_options(TellOptions::new().with_scalars(true)));
    let found = lines(Level::DEBUG, || run(&scalars));
    let ids = found.iter().filter(|line| line.contains(".id "));
    assert_eq!(ids.count(), 4);
}

#[test]
fn values_are_only_there_if_asked_for() {
    let options = TellOptions::new()
        .with_document(true)
        .with_error_messages(true);
    for level in [Level::INFO, Level::TRACE] {
        let found = lines(level, || run(&build(Tracing)));
        assert!(
            !found.iter().any(|line| line.contains("secret")),
            "{found:?}"
        );
        let found = lines(level, || run(&build(Tracing::with_options(options))));
        let source = found.iter().find(|line| line.starts_with("later source="));
        assert_eq!(source.unwrap().matches("secret").count(), 2, "{found:?}");
        let error = found.iter().find(|line| line.starts_with("event"));
        assert!(error.unwrap().contains("error=\"no secret\""), "{found:?}");
    }
}

#[test]
fn a_subscription_has_its_errors() {
    let schema = build(Tracing);
    let found = lines(Level::INFO, || {
        let stream = schema.execute_stream("subscription Ticks { ticks }");
        assert_eq!(stream.count().now_or_never(), Some(2));
    });
    assert_eq!(found[0], "subscribe");
    assert_eq!(found.last().unwrap(), "event message=error path=\"ticks\"");
}

/// Only counts how often it is asked for a field.
struct Fields(Arc<AtomicU64>);

impl Extension for Fields {
    fn resolve<'a>(
        &'a self,
        ctx: &'a extensions::ExtensionContext<'_>,
        info: extensions::ResolveInfo<'a>,
        next: extensions::NextResolve<'a>,
    ) -> extensions::BoxFuture<'a, ServerResult<Option<Value>>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(next.run(ctx, info))
    }
}

struct FieldsFactory(Arc<AtomicU64>);

impl ExtensionFactory for FieldsFactory {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Fields(self.0.clone()))
    }
}

#[test]
fn another_extension_is_told_about_fields() {
    let count = Arc::new(AtomicU64::new(0));
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .extension(Tracing)
        .extension(FieldsFactory(count.clone()))
        .extension(Tracing)
        .finish()
        .unwrap();
    // Two lists with two rows of one field, and one that fails.
    for (level, fields) in [(None, 0), (Some(Level::INFO), 0), (Some(Level::TRACE), 12)] {
        let found = match level {
            Some(level) => lines(level, || run(&schema)),
            None => {
                run(&schema);
                Vec::new()
            }
        };
        assert_eq!(count.swap(0, Ordering::Relaxed), 11);
        let spans = found.iter().filter(|line| line.starts_with("field"));
        assert_eq!(spans.count(), fields);
    }
}

/// Without a subscriber that takes its spans, the extension is not there.
#[test]
fn it_takes_no_memory_when_nobody_listens() {
    let plain = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let traced = build(Tracing);
    let cost = |schema: &Built| {
        run(schema);
        let start = counting::Start::now();
        run(schema);
        start.cost().allocations
    };
    assert_eq!(cost(&traced), cost(&plain));
    let mut costs = (0, 0);
    lines(Level::WARN, || costs = (cost(&traced), cost(&plain)));
    assert_eq!(costs.0, costs.1);
}

#[cfg(feature = "dynamic-schema")]
#[test]
fn a_dynamic_schema_has_the_same_spans() {
    use graphql_turbo::dynamic::{Field, FieldFuture, FieldValue, Object, Schema, TypeRef};

    let row = Object::new("Row").field(Field::new("id", TypeRef::named(TypeRef::INT), |_| {
        FieldFuture::Value(Some(FieldValue::value(1)))
    }));
    let query = Object::new("Query").field(Field::new("row", TypeRef::named("Row"), |_| {
        FieldFuture::Value(Some(FieldValue::owned_any(())))
    }));
    let schema = Schema::build("Query", None, None)
        .extension(Tracing)
        .register(query)
        .register(row)
        .finish()
        .unwrap();
    let run = || {
        let response = schema.execute("query Asks { row { id } }").now_or_never();
        assert!(response.unwrap().is_ok());
    };
    assert!(lines(Level::WARN, run).is_empty());
    let mut expected = vec![
        "request",
        "parse",
        "validation",
        "execute operation=\"Asks\"",
    ];
    assert_eq!(lines(Level::INFO, run), expected);
    expected.push("field path=row parent_type=\"Query\" return_type=\"Row\"");
    assert_eq!(lines(Level::DEBUG, run), expected);
}
