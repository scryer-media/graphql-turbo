// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the OpenTelemetry extension tells a tracer.
#![cfg(feature = "opentelemetry")]

use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    ComplexObject, Context, EmptyMutation, Error, Object, Request, Schema, SimpleObject,
    Subscription, Variables, extensions::TellOptions, json, value,
};
use graphql_turbo_extras::extensions::OpenTelemetry;
use opentelemetry::{
    Context as TraceContext, KeyValue,
    trace::{Span, SpanBuilder, SpanContext, SpanId, Status, TraceContextExt, Tracer},
};

/// Writes down what it is told, or takes nothing and counts how often it was asked.
#[derive(Clone, Default)]
struct Notes {
    records: bool,
    spans: Arc<AtomicUsize>,
    told: Arc<Mutex<Vec<String>>>,
}

struct Note {
    notes: Notes,
    name: String,
    context: SpanContext,
}

impl Note {
    fn tell(&self, what: &str, attributes: impl IntoIterator<Item = KeyValue>) {
        let mut line = format!("{}: {what}", self.name);
        for attribute in attributes {
            line += &format!(" {}={}", attribute.key, attribute.value.as_str());
        }
        self.notes.told.lock().unwrap().push(line);
    }
}

impl Tracer for Notes {
    type Span = Note;

    fn build_with_context(&self, builder: SpanBuilder, parent: &TraceContext) -> Note {
        self.spans.fetch_add(1, Ordering::Relaxed);
        let span = Note {
            notes: self.clone(),
            name: builder.name.into_owned(),
            context: SpanContext::new(
                1_u128.into(),
                SpanId::from_bytes((self.spans.load(Ordering::Relaxed) as u64).to_be_bytes()),
                Default::default(),
                false,
                Default::default(),
            ),
        };
        if self.records {
            let parent = parent.span().span_context().span_id();
            span.tell(
                &format!("in {parent}"),
                builder.attributes.unwrap_or_default(),
            );
        }
        span
    }
}

impl Span for Note {
    fn add_event_with_timestamp<T: Into<Cow<'static, str>>>(
        &mut self,
        name: T,
        _timestamp: SystemTime,
        attributes: Vec<KeyValue>,
    ) {
        self.tell(&name.into(), attributes);
    }

    fn span_context(&self) -> &SpanContext {
        &self.context
    }

    fn is_recording(&self) -> bool {
        self.notes.records
    }

    fn set_attribute(&mut self, attribute: KeyValue) {
        self.tell("has", [attribute]);
    }

    fn set_status(&mut self, _status: Status) {}

    fn update_name<T: Into<Cow<'static, str>>>(&mut self, name: T) {
        self.name = name.into().into_owned();
        if self.notes.records {
            self.tell("is the name", []);
        }
    }

    fn add_link(&mut self, _context: SpanContext, _attributes: Vec<KeyValue>) {}

    fn end_with_timestamp(&mut self, _timestamp: SystemTime) {}
}

struct Query;

#[derive(SimpleObject)]
#[graphql(complex)]
struct User {
    name: String,
}

#[ComplexObject]
impl User {
    async fn mail(&self) -> Option<Result<String, Error>> {
        Some(Err(Error::new("no mail")))
    }
}

#[Object]
impl Query {
    async fn user(&self, name: String, #[graphql(secret)] password: String) -> User {
        let _ = password;
        User { name }
    }

    async fn fails(&self) -> Result<Option<User>, Error> {
        Err(Error::new("ann@example.com is not here"))
    }

    /// The span that is around a resolver.
    async fn around(&self, _ctx: &Context<'_>) -> String {
        let around = TraceContext::current();
        around.span().span_context().span_id().to_string()
    }
}

struct Events;

#[Subscription]
impl Events {
    async fn events(&self) -> impl Stream<Item = i32> {
        stream::iter([1])
    }
}

const QUERY: &str = r#"query($name: String!, $password: String!) {
    user(name: $name, password: $password) { name }
    fails { name }
}"#;

fn request() -> Request {
    Request::new(QUERY).variables(Variables::from_value(value!({
        "name": "ann@example.com",
        "password": "hunter2",
    })))
}

async fn told(
    set: impl Fn(OpenTelemetry<Notes>) -> OpenTelemetry<Notes>,
    request: Request,
) -> Vec<String> {
    let notes = Notes {
        records: true,
        ..Notes::default()
    };
    let schema = Schema::build(Query, EmptyMutation, Events)
        .extension(set(OpenTelemetry::new(notes.clone())))
        .finish()
        .unwrap();
    schema.execute(request).await;
    let told = notes.told.lock().unwrap();
    told.clone()
}

#[tokio::test]
async fn there_are_no_values_by_default() {
    let told = told(|extension| extension, request()).await;
    assert_eq!(
        told,
        [
            "request: in 0000000000000000",
            "parse: in 0000000000000001",
            "validation: in 0000000000000001",
            "validation: has graphql.complexity=4",
            "validation: has graphql.depth=2",
            "execute: in 0000000000000001",
            "user: in 0000000000000004 graphql.parentType=Query graphql.returnType=User!",
            "fails: in 0000000000000004 graphql.parentType=Query graphql.returnType=User",
            "fails: error graphql.error.path=fails",
            "request: error graphql.error.path=fails",
        ]
    );
}

#[tokio::test]
async fn values_are_there_if_they_are_asked_for() {
    let document = told(
        |extension| extension.with_options(TellOptions::new().with_document(true)),
        request(),
    )
    .await;
    let source: Vec<_> = document
        .iter()
        .filter(|line| line.contains("graphql.source="))
        .collect();
    assert_eq!(source.len(), 1, "{document:?}");
    assert!(source[0].contains("ann@example.com"), "{source:?}");
    assert!(!document.concat().contains("hunter2"), "{document:?}");
    assert!(!document.concat().contains("graphql.variables"));

    let variables = told(
        |extension| extension.with_options(TellOptions::new().with_variables(true)),
        request(),
    )
    .await;
    let expected = json::to_string(&request().variables).unwrap();
    let expected = format!("parse: has graphql.variables={expected}");
    assert!(variables.contains(&expected), "{variables:?}");

    let errors = told(
        |extension| extension.with_options(TellOptions::new().with_error_messages(true)),
        request(),
    )
    .await;
    let expected =
        "fails: error graphql.error.path=fails graphql.error=ann@example.com is not here";
    assert!(errors.iter().any(|line| line == expected), "{errors:?}");
}

/// A client may choose a long one, and there is one for each field that is being resolved.
#[tokio::test]
async fn the_name_of_a_span_is_short() {
    let alias = "a".repeat(4096);
    let told = told(
        |extension| extension,
        Request::new(format!("{{ {alias}: fails {{ name }} }}")),
    )
    .await;
    let name = format!("{}\u{2026}: in ", "a".repeat(512));
    let spans = told.iter().filter(|line| line.starts_with(&name));
    assert_eq!(spans.count(), 1, "{told:?}");
}

/// A scalar has no span, and what goes wrong before there is a field has none either.
#[tokio::test]
async fn an_error_without_a_span_of_its_own_is_told() {
    let query = r#"{ user(name: "a", password: "b") { mail } }"#;
    let of_scalar = told(|extension| extension, Request::new(query)).await;
    let errors: Vec<_> = of_scalar
        .iter()
        .filter(|line| line.contains("error"))
        .collect();
    assert_eq!(errors, ["request: error graphql.error.path=user.mail"]);

    let unknown = told(|extension| extension, Request::new("{ nobody }")).await;
    let expected = "request: error graphql.error.code=GRAPHQL_VALIDATION_FAILED";
    assert_eq!(unknown.last().unwrap(), expected);
}

/// A resolver that calls another service hands on the context of the request, whether
/// that is recorded or not.
#[tokio::test]
async fn a_span_that_does_not_record_is_the_only_one() {
    let notes = Notes::default();
    let schema = Schema::build(Query, EmptyMutation, Events)
        .extension(
            OpenTelemetry::new(notes.clone()).with_options(
                TellOptions::new()
                    .with_document(true)
                    .with_variables(true)
                    .with_error_messages(true)
                    .with_scalars(true),
            ),
        )
        .finish()
        .unwrap();
    schema.execute(request()).await;
    assert_eq!(notes.spans.load(Ordering::Relaxed), 1);
    assert_eq!(*notes.told.lock().unwrap(), Vec::<String>::new());

    let response = schema.execute("{ around }").await;
    let expected = value!({ "around": "0000000000000002" });
    assert_eq!(response.into_result().unwrap().data, expected);
}

#[tokio::test]
async fn a_subscription_has_its_name() {
    let notes = Notes {
        records: true,
        ..Notes::default()
    };
    let schema = Schema::build(Query, EmptyMutation, Events)
        .extension(OpenTelemetry::new(notes.clone()))
        .finish()
        .unwrap();
    let responses: Vec<_> = schema
        .execute_stream("subscription { events }")
        .collect()
        .await;
    assert_eq!(responses.len(), 1);
    let told = notes.told.lock().unwrap();
    assert_eq!(
        told[..2],
        ["request: in 0000000000000000", "subscribe: is the name"]
    );
    assert_eq!(told[2], "parse: in 0000000000000001");
}
