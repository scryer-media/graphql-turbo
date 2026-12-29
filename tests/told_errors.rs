// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(all(feature = "log", feature = "tracing"))]
//! What the extensions that write to a log tell of a request.

use std::{
    fmt::Debug,
    sync::{Arc, Mutex},
};

use futures_util::{FutureExt, StreamExt, stream};
use graphql_turbo::{
    extensions::{ExtensionFactory, Logger, Tracing},
    *,
};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

struct Query;

#[Object]
impl Query {
    async fn mail(&self, of: String) -> String {
        of
    }

    async fn fails(&self) -> Option<Result<i32>> {
        Some(Err(Error::new("ann@example.com is not here")))
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn ticks(&self) -> impl futures_util::Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err(Error::new("ann@example.com is not here"))])
    }
}

/// Requests, each with the code and the path of its only error.
const REQUESTS: &[(&str, Option<&str>, Option<&str>)] = &[
    ("{ mail(of: \"ann@example.com\") }", None, None),
    (
        "{ mail(of: \"ann@example.com\") ",
        Some("GRAPHQL_PARSE_FAILED"),
        None,
    ),
    (
        "{ mail(of: \"ann@example.com\", to: \"ann@example.com\") }",
        Some("GRAPHQL_VALIDATION_FAILED"),
        None,
    ),
    ("{ fails }", None, Some("fails")),
    #[cfg(feature = "incremental-delivery")]
    ("{ __typename ... @defer { fails } }", None, Some("fails")),
    ("subscription { ticks }", None, Some("ticks")),
    (
        "subscription { tocks }",
        Some("GRAPHQL_VALIDATION_FAILED"),
        None,
    ),
];

/// Runs all requests, those with `execute` that it can run.
fn run(extension: impl ExtensionFactory) {
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .extension(extension)
        .finish()
        .unwrap();
    for (query, code, path) in REQUESTS {
        if query.starts_with("subscription") {
            let responses = schema.execute_stream(*query).collect::<Vec<_>>();
            let responses = responses.now_or_never().unwrap();
            assert!(responses.last().unwrap().is_err(), "{query}");
            continue;
        }
        #[cfg(feature = "incremental-delivery")]
        if query.contains("@defer") {
            let request = Request::new(*query).accept_parts();
            let responses = schema.execute_stream(request).collect::<Vec<_>>();
            let responses = responses.now_or_never().unwrap();
            let is_err: Vec<_> = responses.iter().map(Response::is_err).collect();
            assert_eq!(is_err, [false, true]);
            continue;
        }
        let response = schema.execute(*query).now_or_never().unwrap();
        assert_eq!(response.is_err(), code.is_some() || path.is_some());
    }
}

/// The code and the path of each error, as `code=.. path=..`.
fn expected() -> Vec<String> {
    let of = |(_, code, path): &(&str, Option<&str>, Option<&str>)| {
        let code = code.map(|code| format!("code={code}"));
        let path = path.map(|path| format!("path={path}"));
        let told = code.into_iter().chain(path).collect::<Vec<_>>();
        (!told.is_empty()).then(|| told.join(" "))
    };
    REQUESTS.iter().filter_map(of).collect()
}

struct Logged(Mutex<Vec<String>>);

static LOGGED: Logged = Logged(Mutex::new(Vec::new()));

impl log::Log for Logged {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        if record.target() == "graphql-turbo" {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// All of it is one test, as a process has one logger.
#[test]
fn the_logger_tells_each_error_and_no_value() {
    log::set_logger(&LOGGED).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let logged = |extension: Logger| {
        run(extension);
        std::mem::take(&mut *LOGGED.0.lock().unwrap())
    };

    let lines = logged(Logger);
    let errors = lines
        .iter()
        .filter_map(|line| line.strip_prefix("[Error] "));
    assert_eq!(errors.collect::<Vec<_>>(), expected(), "{lines:?}");
    assert!(!lines.concat().contains("example.com"), "{lines:?}");
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

struct Line(Vec<String>);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() != "message" {
            let value = format!("{value:?}");
            self.0
                .push(format!("{}={}", field.name(), value.trim_matches('"')));
        }
    }
}

impl Subscriber for Events {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line(Vec::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0.join(" "));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[test]
fn tracing_tells_the_same() {
    let events = Events::default();
    tracing::subscriber::with_default(events.clone(), || run(Tracing));
    assert_eq!(*events.0.lock().unwrap(), expected());
}
