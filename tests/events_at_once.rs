// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! `subscription_events_at_once`: several events are resolved at the same time, and answered in
//! the order of the stream. The tests open each resolver themselves and ask for the responses
//! one poll at a time, so nothing in them takes time.

#![cfg(all(feature = "resolvers", feature = "dynamic-schema"))]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{
    FutureExt,
    future::BoxFuture,
    stream::{self, BoxStream, Stream, StreamExt},
};
use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, LimitReport, NextExecute},
    http::WebSocketProtocols,
    *,
};
use tokio::sync::Semaphore;

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;

use socket::Socket;

const EVENTS: usize = 12;

/// What holds each event until the test lets it go on, and what became of them.
#[derive(Clone)]
struct Events(Arc<State>);

struct State {
    gates: Vec<Semaphore>,
    /// How many the stream gave.
    taken: AtomicUsize,
    /// Those whose resolvers were called, in that order.
    started: Mutex<Vec<usize>>,
    /// How many of these resolvers wait.
    waiting: AtomicUsize,
}

struct Waits<'a>(&'a State);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Events {
    fn new() -> Self {
        Self(Arc::new(State {
            gates: (0..EVENTS).map(|_| Semaphore::new(0)).collect(),
            taken: AtomicUsize::new(0),
            started: Mutex::default(),
            waiting: AtomicUsize::new(0),
        }))
    }

    fn open(&self, number: usize) {
        self.0.gates[number].add_permits(1);
    }

    async fn wait(&self, number: usize) {
        self.0.started.lock().unwrap().push(number);
        self.0.waiting.fetch_add(1, Ordering::SeqCst);
        let _waits = Waits(&self.0);
        self.0.gates[number].acquire().await.unwrap().forget();
    }

    fn started(&self) -> Vec<usize> {
        self.0.started.lock().unwrap().clone()
    }

    fn taken(&self) -> usize {
        self.0.taken.load(Ordering::SeqCst)
    }

    fn waiting(&self) -> usize {
        self.0.waiting.load(Ordering::SeqCst)
    }

    /// The numbers, of which there is always a next one until they are over.
    fn numbers(&self) -> impl Stream<Item = usize> + Send + 'static {
        let state = self.0.clone();
        stream::iter(0..EVENTS).inspect(move |_| {
            state.taken.fetch_add(1, Ordering::SeqCst);
        })
    }
}

struct Query;

#[Object]
impl Query {
    async fn ready(&self) -> bool {
        true
    }
}

struct Event {
    number: usize,
    events: Events,
}

#[Object]
impl Event {
    async fn value(&self) -> usize {
        self.events.wait(self.number).await;
        self.number
    }

    /// Fails with so many errors as its number says.
    async fn failures(&self) -> Vec<Option<Failure>> {
        self.events.wait(self.number).await;
        let of = self.number;
        (0..of).map(|_| Some(Failure { of })).collect()
    }
}

struct Failure {
    of: usize,
}

#[Object]
impl Failure {
    async fn of(&self) -> Result<usize> {
        Err(format!("of {}", self.of).into())
    }
}

struct Subscription(Events);

#[Subscription]
impl Subscription {
    async fn events(&self) -> impl Stream<Item = Event> {
        let events = self.0.clone();
        self.0.numbers().map(move |number| Event {
            number,
            events: events.clone(),
        })
    }

    /// The third is an error.
    async fn breaks(&self) -> impl Stream<Item = Result<Event>> {
        let events = self.0.clone();
        self.0.numbers().map(move |number| match number {
            2 => Err("the stream broke".into()),
            _ => Ok(Event {
                number,
                events: events.clone(),
            }),
        })
    }

    /// Those that the test sends.
    async fn sent(&self, ctx: &Context<'_>) -> Result<impl Stream<Item = Event>> {
        type Receiver = futures_channel::mpsc::UnboundedReceiver<usize>;
        let receiver = ctx.data::<Mutex<Option<Receiver>>>()?;
        let receiver = receiver.lock().unwrap().take().ok_or("taken")?;
        let events = self.0.clone();
        Ok(receiver.map(move |number| Event {
            number,
            events: events.clone(),
        }))
    }
}

type Builder = SchemaBuilder<Query, EmptyMutation, Subscription>;

fn build(events: &Events) -> Builder {
    Schema::build(Query, EmptyMutation, Subscription(events.clone()))
}

/// The same in a dynamic schema.
fn dynamic(events: &Events) -> dynamic::SchemaBuilder {
    use graphql_turbo::dynamic::*;

    let (in_event, in_stream) = (events.clone(), events.clone());
    let event = Object::new("Event").field(Field::new(
        "value",
        TypeRef::named_nn(TypeRef::INT),
        move |ctx| {
            let events = in_event.clone();
            FieldFuture::new(async move {
                let number = *ctx.parent_value.try_downcast_ref::<usize>()?;
                events.wait(number).await;
                Ok(Some(Value::from(number)))
            })
        },
    ));
    let query = Object::new("Query").field(Field::new(
        "ready",
        TypeRef::named(TypeRef::BOOLEAN),
        |_| FieldFuture::Value(None),
    ));
    let field = SubscriptionField::new("events", TypeRef::named_nn("Event"), move |_| {
        let numbers = in_stream.numbers();
        SubscriptionFieldFuture::new(async move {
            Ok(numbers.map(|number| Ok(FieldValue::owned_any(number))))
        })
    });
    Schema::build("Query", None, Some("Subscription"))
        .register(event)
        .register(query)
        .register(Subscription::new("Subscription").field(field))
}

const VALUES: &str = "subscription { events { value } }";

type Responses = BoxStream<'static, Response>;

/// Asks once. `None` if there is nothing yet.
fn poll(responses: &mut Responses) -> Option<Response> {
    let polled = responses.next().now_or_never()?;
    Some(polled.expect("there is a next one"))
}

fn is_over(responses: &mut Responses) -> bool {
    matches!(responses.next().now_or_never(), Some(None))
}

fn event(number: usize) -> Value {
    value!({ "events": { "value": number } })
}

fn data(response: Option<Response>) -> Option<Value> {
    let response = response?;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    Some(response.data)
}

#[test]
fn without_it_there_is_one_event_at_a_time() {
    let count_one = |builder: Builder| builder.subscription_events_at_once(1);
    for set in [|builder| builder, count_one as fn(Builder) -> Builder] {
        let events = Events::new();
        let schema = set(build(&events)).finish().unwrap();
        let mut responses = schema.execute_stream(VALUES).boxed();
        events.open(1);
        for _ in 0..3 {
            assert_eq!(data(poll(&mut responses)), None);
            assert_eq!((events.taken(), events.started()), (1, vec![0]));
        }
        events.open(0);
        assert_eq!(data(poll(&mut responses)), Some(event(0)));
        assert_eq!((events.taken(), events.started()), (1, vec![0]));
        assert_eq!(data(poll(&mut responses)), Some(event(1)));
        assert_eq!((events.taken(), events.started()), (2, vec![0, 1]));
    }
}

/// Three are resolved together, the last of them is done first, and no fourth is taken before
/// the client has a response.
fn runs_three(events: &Events, mut responses: Responses) {
    assert_eq!(data(poll(&mut responses)), None);
    assert_eq!((events.taken(), events.started()), (3, vec![0, 1, 2]));
    events.open(2);
    assert_eq!(data(poll(&mut responses)), None);
    events.open(1);
    assert_eq!(data(poll(&mut responses)), None);
    // Those that are done still count.
    assert_eq!((events.taken(), events.started()), (3, vec![0, 1, 2]));
    events.open(0);
    assert_eq!(data(poll(&mut responses)), Some(event(0)));
    // The client is slow, and nothing happens.
    assert_eq!(events.taken(), 3);
    assert_eq!(data(poll(&mut responses)), Some(event(1)));
    assert_eq!(events.taken(), 4);
    assert_eq!(data(poll(&mut responses)), Some(event(2)));
    assert_eq!(data(poll(&mut responses)), None);
    assert_eq!(
        (events.taken(), events.started()),
        (6, vec![0, 1, 2, 3, 4, 5])
    );

    for number in (3..EVENTS).rev() {
        events.open(number);
    }
    for number in 3..EVENTS {
        assert_eq!(data(poll(&mut responses)), Some(event(number)));
    }
    assert!(is_over(&mut responses));
    assert_eq!(events.taken(), EVENTS);
}

#[test]
fn events_are_resolved_together_and_answered_in_order() {
    let events = Events::new();
    let schema = build(&events).subscription_events_at_once(3);
    let schema = schema.finish().unwrap();
    runs_three(&events, schema.execute_stream(VALUES).boxed());
}

#[test]
fn so_are_those_of_a_dynamic_schema() {
    let events = Events::new();
    let schema = dynamic(&events).subscription_events_at_once(3);
    let schema = schema.finish().unwrap();
    runs_three(&events, schema.execute_stream(VALUES).boxed());
}

/// Counts what is executed.
struct Counts(Arc<AtomicUsize>);

impl ExtensionFactory for Counts {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self(self.0.clone()))
    }
}

impl Extension for Counts {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let response = next.run(ctx, operation_name).await;
            let errors = response.errors.len();
            response.extension("errors", Value::from(errors))
        })
    }
}

/// Each event has its own errors, its own count for the limits, and its own extensions.
#[test]
fn an_event_has_nothing_of_the_others() {
    let events = Events::new();
    let executed = Arc::new(AtomicUsize::new(0));
    let schema = build(&events)
        .subscription_events_at_once(5)
        .limit_execution_errors(3)
        .extension(Counts(executed.clone()))
        .extension(LimitReport::always())
        .finish()
        .unwrap();
    let query = "subscription { events { failures { of } } }";
    let mut responses = schema.execute_stream(query).boxed();
    assert!(poll(&mut responses).is_none());
    assert_eq!(executed.load(Ordering::SeqCst), 5);
    for number in (0..5).rev() {
        events.open(number);
    }
    // The events 0 to 3 together have more errors than one may have.
    for number in 0..4 {
        let response = poll(&mut responses).unwrap();
        let nulls = vec![Value::Null; number];
        let expected = value!({ "events": { "failures": (Value::List(nulls)) } });
        assert_eq!(response.data, expected);
        let messages: Vec<_> = response.errors.iter().map(|err| &*err.message).collect();
        assert_eq!(messages, vec![format!("of {number}"); number]);
        assert_eq!(response.extensions["errors"], Value::from(number));
        let report = serde_json::to_value(&response.extensions["limits"]).unwrap();
        let used = &report["used"]["EXECUTION_ERRORS"]["used"];
        assert_eq!(*used, serde_json::json!(number));
    }
    let response = poll(&mut responses).unwrap();
    assert_eq!(response.data, Value::Null);
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::TooManyExecutionErrors)
    );
}

/// Nothing is taken after an error of the stream, which is the last response.
#[test]
fn an_error_of_the_stream_is_the_last_response() {
    let events = Events::new();
    let schema = build(&events).subscription_events_at_once(8);
    let schema = schema.finish().unwrap();
    let query = "subscription { breaks { value } }";
    let mut responses = schema.execute_stream(query).boxed();
    assert!(poll(&mut responses).is_none());
    assert_eq!((events.taken(), events.started()), (3, vec![0, 1]));
    events.open(1);
    assert!(poll(&mut responses).is_none());
    events.open(0);
    for number in 0..2 {
        let expected = value!({ "breaks": { "value": number } });
        assert_eq!(data(poll(&mut responses)), Some(expected));
    }
    let last = poll(&mut responses).unwrap();
    assert_eq!(last.data, Value::Null);
    let messages: Vec<_> = last.errors.iter().map(|err| &*err.message).collect();
    assert_eq!(messages, ["the stream broke"]);
    assert!(is_over(&mut responses));
    assert_eq!(events.taken(), 3);
}

#[test]
fn all_that_was_taken_is_dropped_with_the_subscription() {
    let events = Events::new();
    let schema = build(&events).subscription_events_at_once(4);
    let schema = schema.finish().unwrap();
    let mut responses = schema.execute_stream(VALUES).boxed();
    assert!(poll(&mut responses).is_none());
    assert_eq!(events.waiting(), 4);
    events.open(0);
    assert_eq!(data(poll(&mut responses)), Some(event(0)));
    assert_eq!(events.waiting(), 3);
    drop(responses);
    assert_eq!(events.waiting(), 0);
    assert_eq!(events.taken(), 4);
}

/// An event does not wait for the next one, and one that comes is resolved beside the others.
#[test]
fn events_that_come_one_by_one() {
    let events = Events::new();
    let (sender, receiver) = futures_channel::mpsc::unbounded::<usize>();
    let schema = build(&events)
        .subscription_events_at_once(3)
        .data(Mutex::new(Some(receiver)))
        .finish()
        .unwrap();
    let query = "subscription { sent { value } }";
    let mut responses = schema.execute_stream(query).boxed();
    let sent = |number: usize| Some(value!({ "sent": { "value": number } }));
    assert_eq!(data(poll(&mut responses)), None);
    events.open(7);
    sender.unbounded_send(7).unwrap();
    assert_eq!(data(poll(&mut responses)), sent(7));
    assert_eq!(data(poll(&mut responses)), None);
    sender.unbounded_send(4).unwrap();
    assert_eq!(data(poll(&mut responses)), None);
    sender.unbounded_send(5).unwrap();
    events.open(5);
    assert_eq!(data(poll(&mut responses)), None);
    assert_eq!(events.started(), [7, 4, 5]);
    // The stream ends before the events that it gave.
    drop(sender);
    assert_eq!(data(poll(&mut responses)), None);
    events.open(4);
    assert_eq!(data(poll(&mut responses)), sent(4));
    assert_eq!(data(poll(&mut responses)), sent(5));
    assert!(is_over(&mut responses));
}

#[tokio::test]
async fn over_a_websocket() {
    let events = Events::new();
    let schema = build(&events).subscription_events_at_once(4);
    let schema = schema.finish().unwrap();
    let (sender, receiver) = futures_channel::mpsc::unbounded();
    let mut messages = Socket::new(schema, receiver, WebSocketProtocols::GraphqlTransportWs);
    let send = |message: serde_json::Value| sender.unbounded_send(message.to_string()).unwrap();
    send(serde_json::json!({ "type": "connection_init" }));
    send(serde_json::json!({ "type": "subscribe", "id": "1", "payload": { "query": VALUES } }));
    let mut next = async || {
        let text = messages.next().await.unwrap().into_text().unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    assert_eq!(next().await["type"], "connection_ack");
    for number in (0..EVENTS).rev() {
        events.open(number);
    }
    for number in 0..EVENTS {
        assert_eq!(
            next().await,
            serde_json::json!({
                "type": "next",
                "id": "1",
                "payload": { "data": { "events": { "value": number } } },
            })
        );
    }
    assert_eq!(
        next().await,
        serde_json::json!({ "type": "complete", "id": "1" })
    );
}

#[test]
fn how_many_there_can_be() {
    let events = Events::new();
    for value in [1, 256] {
        let schema = build(&events).subscription_events_at_once(value);
        assert!(schema.finish().is_ok());
        let schema = dynamic(&events).subscription_events_at_once(value);
        assert!(schema.finish().is_ok());
    }
    for value in [0, 257, usize::MAX] {
        let expected = SchemaError::EventsAtOnce { value, most: 256 };
        let schema = build(&events).subscription_events_at_once(value);
        assert_eq!(schema.finish().err(), Some(expected.clone()));
        let schema = dynamic(&events).subscription_events_at_once(value);
        assert_eq!(schema.finish().err(), Some(expected.clone()));
        assert_eq!(
            expected.to_string(),
            format!(
                "The number of events of a subscription at once is {value}, and can be 1 to 256"
            )
        );
    }
}
