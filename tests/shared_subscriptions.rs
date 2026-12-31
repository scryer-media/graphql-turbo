// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Events that are resolved once for all subscribers that ask for the same. The tests count
//! what is resolved, open each resolver themselves and ask for the responses one poll at a
//! time, so nothing in them takes time.

#![cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context as TaskContext, Poll, Wake, Waker},
    time::Duration,
};

use futures_util::{
    FutureExt, StreamExt,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use graphql_turbo::{
    extensions::{
        Analyzer, EventSharing, Extension, ExtensionContext, ExtensionFactory, LimitReport,
        LimitUsage, NextExecute, NextParseQuery, NextResolve, ResolveInfo,
    },
    http::{IncomingRequest, RequestHead, RequestOptions, ResponseBody, WebSocketProtocols},
    runtime::{FutureObj, Runtime, Spawn, SpawnError, Timer},
    shared_subscriptions::*,
    *,
};
use tokio::sync::Semaphore;

#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;
#[path = "support/tasks.rs"]
#[allow(dead_code)]
mod tasks;

use socket::Socket;
use tasks::{NoTimer, Tasks};

tokio::task_local! {
    static OF_TASK: &'static str;
}

/// What the resolvers did.
#[derive(Default)]
struct Seen {
    /// The events whose number was asked for, in that order.
    calls: Mutex<Vec<i32>>,
    waiting: AtomicUsize,
}

impl Seen {
    fn take_calls(&self) -> Vec<i32> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

struct Waits<'a>(&'a Seen);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Job {
    number: i32,
    /// How long its text is.
    text: usize,
    seen: Arc<Seen>,
    gate: Arc<Semaphore>,
}

/// Who a subscriber is.
#[derive(Clone)]
struct Viewer(&'static str);

/// What it is in.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Tenant(&'static str);

/// Who has signed in.
#[derive(Clone, PartialEq, Eq, Hash)]
struct User(u32);

/// What is made for each resolution.
struct Made(String);

fn is_admin(ctx: &Context<'_>) -> Result<()> {
    match ctx.data::<Viewer>()?.0 {
        "admin" => Ok(()),
        _ => Err("not for you".into()),
    }
}

#[Object]
impl Job {
    async fn number(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        self.number
    }

    /// Waits until the test opens the gate.
    async fn later(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        self.seen.waiting.fetch_add(1, Ordering::SeqCst);
        let _waits = Waits(&self.seen);
        self.gate.acquire().await.unwrap().forget();
        self.number
    }

    /// Waits as often as its number.
    async fn steps(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        for _ in 0..self.number {
            self.gate.acquire().await.unwrap().forget();
        }
        self.number
    }

    async fn plus(&self, more: i32) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        self.number + more
    }

    /// As many that wait as its number.
    async fn waiters(&self) -> Vec<Job> {
        let waiter = |_| Job {
            number: self.number,
            text: self.text,
            seen: self.seen.clone(),
            gate: self.gate.clone(),
        };
        (0..self.number).map(waiter).collect()
    }

    async fn text(&self) -> String {
        self.seen.calls.lock().unwrap().push(self.number);
        "x".repeat(self.text)
    }

    async fn failures(&self) -> Vec<Option<Failure>> {
        self.seen.calls.lock().unwrap().push(self.number);
        (0..self.number).map(|_| Some(Failure)).collect()
    }

    /// Looks for the data of a subscriber.
    async fn sees(&self, ctx: &Context<'_>) -> Result<Option<String>> {
        Ok(Some(ctx.data::<Viewer>()?.0.to_string()))
    }

    async fn tenant(&self, ctx: &Context<'_>) -> Result<&'static str> {
        Ok(ctx.data::<Tenant>()?.0)
    }

    async fn made(&self, ctx: &Context<'_>) -> Result<String> {
        Ok(ctx.data::<Made>()?.0.clone())
    }

    async fn of_schema(&self, ctx: &Context<'_>) -> Result<u8> {
        Ok(*ctx.data::<u8>()?)
    }

    #[graphql(shared = false)]
    async fn viewer(&self, ctx: &Context<'_>) -> Result<&'static str> {
        Ok(ctx.data::<Viewer>()?.0)
    }

    #[graphql(guard = is_admin)]
    async fn secret(&self) -> Option<i32> {
        Some(self.number)
    }

    async fn as_node(&self) -> Node {
        Node::Own(Own { id: self.number })
    }

    async fn open(&self) -> Open {
        Open { id: self.number }
    }

    async fn of_task(&self) -> &'static str {
        OF_TASK.try_with(|name| *name).unwrap_or("nobody")
    }

    async fn panics(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        assert!(self.number != 13, "this is what the test is about");
        self.number
    }
}

struct Failure;

#[Object]
impl Failure {
    async fn of(&self) -> Result<i32> {
        Err("no".into())
    }
}

struct Open {
    id: i32,
}

#[Object]
impl Open {
    async fn id(&self) -> i32 {
        self.id
    }
}

struct Own {
    id: i32,
}

#[Object(shared = false)]
impl Own {
    async fn id(&self) -> i32 {
        self.id
    }
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Node {
    Own(Own),
    Open(Open),
}

#[derive(SimpleObject)]
#[graphql(complex, guard = is_admin)]
struct Behind {
    plain: i32,
}

#[ComplexObject]
impl Behind {
    async fn complex(&self) -> i32 {
        1
    }
}

#[derive(SimpleObject)]
struct Parts {
    open: i32,
    #[graphql(flatten, shared = false)]
    own: Own,
}

struct Query;

#[Object]
impl Query {
    async fn node(&self) -> Option<Node> {
        None
    }
}

#[derive(Clone)]
struct Hubs {
    jobs: SharedEvents<Job>,
    topics: SharedTopics<i32, Job>,
    behind: SharedEvents<Behind>,
    parts: SharedEvents<Parts>,
}

struct Subscription(Hubs);

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn job(&self) -> SharedStream<Job> {
        self.0.jobs.subscribe()
    }

    #[graphql(shared)]
    async fn scoped(&self, ctx: &Context<'_>) -> Result<SharedStream<Job>> {
        let tenant = ctx.data::<Tenant>()?.clone();
        Ok(self.0.jobs.subscribe_scoped(tenant))
    }

    #[graphql(shared)]
    async fn topic(&self, ctx: &Context<'_>, id: i32) -> SharedStream<Job> {
        let stream = self.0.topics.subscribe(&id);
        match ctx.data_opt::<User>() {
            Some(user) => stream.for_client(user.clone()),
            None => stream,
        }
    }

    #[graphql(shared, guard = is_admin)]
    async fn guarded(&self, at_most: Option<i32>) -> SharedStream<Job> {
        let _ = at_most;
        self.0.jobs.subscribe()
    }

    /// The same without the attribute.
    async fn unshared(&self) -> SharedStream<Job> {
        self.0.jobs.subscribe()
    }

    #[graphql(shared)]
    async fn behind(&self) -> SharedStream<Behind> {
        self.0.behind.subscribe()
    }

    #[graphql(shared)]
    async fn parts(&self) -> SharedStream<Parts> {
        self.0.parts.subscribe()
    }
}

struct Test {
    schema: Schema<Query, EmptyMutation, Subscription>,
    hubs: Hubs,
    seen: Arc<Seen>,
    gate: Arc<Semaphore>,
}

type Responses = BoxStream<'static, Response>;
type Builder = SchemaBuilder<Query, EmptyMutation, Subscription>;

impl Test {
    fn new() -> Self {
        Self::with(SharedOptions::new(8, Lag::Skip), |schema| schema)
    }

    fn with(options: SharedOptions<Job>, set: impl FnOnce(Builder) -> Builder) -> Self {
        Self::with_spawner(Tasks, options, set)
    }

    fn with_spawner(
        spawner: impl Spawn + Send + Sync + 'static,
        options: SharedOptions<Job>,
        set: impl FnOnce(Builder) -> Builder,
    ) -> Self {
        let hubs = Hubs {
            jobs: SharedEvents::new(spawner, NoTimer, options.clone()),
            topics: SharedTopics::new(Tasks, NoTimer, options),
            behind: SharedEvents::new(Tasks, NoTimer, SharedOptions::new(1, Lag::Skip)),
            parts: SharedEvents::new(Tasks, NoTimer, SharedOptions::new(1, Lag::Skip)),
        };
        let schema = Schema::build(Query, EmptyMutation, Subscription(hubs.clone()))
            .document_cache(DocumentCacheOptions::default())
            .data(5_u8);
        Self {
            schema: set(schema).finish().unwrap(),
            hubs,
            seen: Arc::default(),
            gate: Arc::new(Semaphore::new(0)),
        }
    }

    fn job(&self, number: i32) -> Job {
        Job {
            number,
            text: number as usize,
            seen: self.seen.clone(),
            gate: self.gate.clone(),
        }
    }

    fn send(&self, number: i32) {
        let delivery = self.hubs.jobs.send(self.job(number));
        delivery.unwrap();
    }

    /// One that has subscribed, and waits for the first event.
    fn subscribe(&self, request: impl Into<Request>) -> Responses {
        let mut responses = self.schema.execute_stream(request).boxed();
        assert!(poll(&mut responses).is_none());
        responses
    }

    fn subscribe_all(&self, many: usize, request: &str) -> Vec<Responses> {
        (0..many).map(|_| self.subscribe(request)).collect()
    }

    /// One of a user, which waits for the first event of a topic.
    fn subscribe_as(&self, user: u32, id: i32, fields: &str) -> Responses {
        let query = format!("subscription {{ topic(id: {id}) {{ {fields} }} }}");
        self.subscribe(Request::new(query).data(User(user)))
    }

    /// The stream of a topic, for a user.
    fn stream_of(&self, user: u32, id: i32) -> SharedStream<Job> {
        self.hubs.topics.subscribe(&id).for_client(User(user))
    }

    fn send_long(&self, id: i32, number: i32, text: usize) {
        let job = Job {
            text,
            ..self.job(number)
        };
        self.hubs.topics.send(&id, job).unwrap();
    }

    /// One user, in fewer topics than it may be in, remembers answers of which each is as long
    /// as there is room for.
    fn use_up(&self, total: usize, most: usize) -> Vec<Responses> {
        let mut all = Vec::new();
        for id in 100..115 {
            let left = total.saturating_sub(self.hubs.topics.stats().answer_bytes);
            let text = most.min(left / 2).saturating_sub(40);
            if text == 0 {
                break;
            }
            let mut one = self.subscribe_as(1, id, "text");
            self.send_long(id, id, text);
            assert_eq!(poll(&mut one).unwrap().errors, []);
            all.push(one);
        }
        self.seen.take_calls();
        all
    }

    fn check(&self, request: impl Into<Request> + Send) -> Result<(), NotShared> {
        let check = self.schema.check_shared_subscription(request);
        check.now_or_never().expect("nothing in it waits")
    }
}

/// Asks, and again once the tasks went on. `None` if there is nothing yet.
fn poll(responses: &mut Responses) -> Option<Response> {
    loop {
        if let Some(polled) = responses.next().now_or_never() {
            return Some(polled.expect("there is a next one"));
        }
        if !Tasks::run() {
            return None;
        }
    }
}

fn is_over(responses: &mut Responses) -> bool {
    matches!(responses.next().now_or_never(), Some(None))
}

/// The data of the next response, which is there and has no errors.
fn data(responses: &mut Responses) -> Value {
    let response = poll(responses).expect("there is a response");
    assert_eq!(response.errors, []);
    // It is text, so that it can be compared.
    read(&response)
}

fn read(response: &Response) -> Value {
    serde_json::from_str(&serde_json::to_string(&response.data).unwrap()).unwrap()
}

fn number(field: &str, number: i32) -> Value {
    from_json(serde_json::json!({ field: { "number": number } }))
}

fn from_json(json: serde_json::Value) -> Value {
    serde_json::from_value(json).unwrap()
}

const NUMBER: &str = "subscription { job { number } }";

#[test]
fn an_event_is_resolved_once_for_all_who_ask_for_the_same() {
    let test = Test::new();
    // Nobody is there.
    test.send(0);
    let mut all = test.subscribe_all(50, NUMBER);
    for event in 1..4 {
        test.send(event);
        for responses in &mut all {
            assert_eq!(data(responses), number("job", event));
        }
        assert_eq!(test.seen.take_calls(), [event]);
    }
    assert!(all.iter_mut().all(|one| poll(one).is_none()));
}

/// The streams end when no more events can be sent, after those that were.
#[test]
fn the_streams_end_with_the_hub() {
    let jobs = SharedEvents::new(Tasks, NoTimer, SharedOptions::new(4, Lag::Skip));
    let mut events = jobs.subscribe();
    let other = jobs.clone();
    drop(jobs);
    assert_eq!(other.send(1).unwrap().subscribers(), 1);
    drop(other);
    let first = events.next().now_or_never().unwrap();
    assert_eq!(*first.unwrap().unwrap(), 1);
    assert!(events.next().now_or_never().unwrap().is_none());

    let topics = SharedTopics::new(Tasks, NoTimer, SharedOptions::new(4, Lag::Skip));
    let mut events = topics.subscribe(&"a");
    assert_eq!(topics.send(&"a", 1).unwrap().subscribers(), 1);
    assert_eq!(topics.send(&"b", 2).unwrap().subscribers(), 0);
    drop(topics);
    let first = events.next().now_or_never().unwrap();
    assert_eq!(*first.unwrap().unwrap(), 1);
    assert!(events.next().now_or_never().unwrap().is_none());
}

/// A schema has the hub, and each subscriber has the schema. So nothing ends by itself.
#[test]
fn a_hub_of_a_schema_is_closed() {
    let test = Test::new();
    let mut all = test.subscribe_all(2, NUMBER);
    all.push(test.subscribe("subscription { unshared { number } }"));
    assert_eq!(test.hubs.jobs.send(test.job(1)).unwrap().subscribers(), 3);
    test.hubs.jobs.close();
    for (at, responses) in all.iter_mut().enumerate() {
        let field = if at < 2 { "job" } else { "unshared" };
        assert_eq!(data(responses), number(field, 1));
        assert!(is_over(responses));
    }
    let closed = test.hubs.jobs.send(test.job(2)).unwrap_err();
    assert_eq!(closed.to_string(), "the hub is closed");
    assert_eq!(closed.into_event().number, 2);
    let mut late = test.schema.execute_stream(NUMBER).boxed();
    let response = poll(&mut late).unwrap();
    assert_eq!(response.errors[0].code, Some(ErrorCode::SubscriptionClosed));
    assert_eq!(
        response.errors[0].path(),
        [PathSegment::Field("job".into())]
    );
    assert!(is_over(&mut late));
}

#[test]
fn one_topic_or_all_of_them_are_closed() {
    let test = Test::new();
    let topic = |id: i32| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    let send = |id: i32, number: i32| {
        let sent = test.hubs.topics.send(&id, test.job(number));
        sent.map(Sent::subscribers)
    };
    let mut all = [1, 1, 2].map(|id| test.subscribe(topic(id)));
    assert_eq!(send(1, 5).unwrap(), 2);
    assert!(test.hubs.topics.close_topic(&1));
    assert!(!test.hubs.topics.close_topic(&3));
    for responses in &mut all[..2] {
        assert_eq!(data(responses), number("topic", 5));
        assert!(is_over(responses));
    }
    // The other one goes on, and the key can be used again, also while the old ones are there.
    assert_eq!(send(1, 6).unwrap(), 0);
    let mut again = test.subscribe(topic(1));
    assert_eq!(send(1, 7).unwrap(), 1);
    assert_eq!(data(&mut again), number("topic", 7));
    assert_eq!(send(2, 8).unwrap(), 1);
    assert_eq!(data(&mut all[2]), number("topic", 8));

    test.hubs.topics.close();
    assert!(is_over(&mut again) && is_over(&mut all[2]));
    assert_eq!(send(1, 9).unwrap_err().into_event().number, 9);
    let mut late = test.schema.execute_stream(topic(4)).boxed();
    let response = poll(&mut late).unwrap();
    assert_eq!(response.errors[0].code, Some(ErrorCode::SubscriptionClosed));
}

/// Without the attribute it is a stream as any other.
#[test]
fn a_field_without_the_attribute_shares_nothing() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, "subscription { unshared { number } }");
    test.send(7);
    for responses in &mut all {
        assert_eq!(data(responses), number("unshared", 7));
    }
    assert_eq!(test.seen.take_calls(), [7, 7, 7]);
}

#[test]
fn what_differs_is_resolved_on_its_own() {
    let test = Test::new();
    let plus = |by: Option<i32>, undeclared: i32| {
        let query = "subscription($by: Int! = 1) { job { plus(more: $by) } }";
        let variables = match by {
            Some(by) => value!({ "by": by, "undeclared": undeclared }),
            None => value!({ "undeclared": undeclared }),
        };
        Request::new(query).variables(Variables::from_value(variables))
    };
    let two = "query Q { node { id } } \
               subscription A { job { number } } subscription B { job { number } }";
    let named = |name: &str| Request::new(two).operation_name(name);
    let requests = [
        (Request::new(NUMBER), number("job", 1)),
        // Another shape.
        (
            Request::new("subscription { job { a: number } }"),
            value!({ "job": { "a": 1 } }),
        ),
        // Another name in the response.
        (
            Request::new("subscription { other: job { number } }"),
            number("other", 1),
        ),
        (plus(Some(2), 1), value!({ "job": { "plus": 3 } })),
        (plus(Some(3), 1), value!({ "job": { "plus": 4 } })),
        // This is the default, whether it is written or not.
        (plus(Some(1), 1), value!({ "job": { "plus": 2 } })),
        (plus(None, 2), value!({ "job": { "plus": 2 } })),
        (named("A"), number("job", 1)),
        (named("B"), number("job", 1)),
    ];
    let subscribe = |(request, _): &(Request, Value)| {
        let mut copy = Request::new(&request.query).variables(request.variables.clone());
        copy.operation_name.clone_from(&request.operation_name);
        test.subscribe(copy)
    };
    let mut twice: Vec<_> = requests.iter().chain(&requests).map(subscribe).collect();
    test.send(1);
    for (responses, (_, expected)) in twice.iter_mut().zip(requests.iter().chain(&requests)) {
        assert_eq!(data(responses), *expected);
    }
    // The two of the default are one, and all the others are on their own.
    assert_eq!(test.seen.take_calls(), [1; 8]);
}

#[test]
fn scopes_do_not_mix() {
    let options = SharedOptions::new(8, Lag::Skip)
        .data(|tenant: &Tenant| {
            let mut data = Data::default();
            data.insert(Made(format!("for {}", tenant.0)));
            data
        })
        .data(|(): &()| {
            let mut data = Data::default();
            data.insert(Made("for all".into()));
            data
        });
    let test = Test::with(options, |schema| schema);
    let query = "subscription { scoped { number tenant made ofSchema } }";
    let request = |tenant| Request::new(query).data(Tenant(tenant));
    let mut all: Vec<_> = ["a", "b", "a", "b", "a"]
        .map(|tenant| (tenant, test.subscribe(request(tenant))))
        .into();
    test.send(1);
    for (tenant, responses) in &mut all {
        let expected = value!({ "scoped": {
            "number": 1,
            "tenant": (*tenant),
            "made": (format!("for {tenant}")),
            "ofSchema": 5,
        } });
        assert_eq!(data(responses), expected);
    }
    assert_eq!(test.seen.take_calls(), [1, 1]);

    let mut whole = test.subscribe("subscription { job { made } }");
    test.send(2);
    assert_eq!(data(&mut whole), value!({ "job": { "made": "for all" } }));
}

/// Nothing that one subscriber has gets into the answer of another one.
#[test]
fn a_shared_event_has_no_data_of_a_request() {
    let test = Test::new();
    let query = "subscription { job { number sees } }";
    let request = |name| Request::new(query).data(Viewer(name));
    let mut session = Data::default();
    session.insert(Viewer("session"));
    let with_session = test
        .schema
        .execute_stream_with_session_data(query, Arc::new(session));
    let mut all = vec![
        test.subscribe(request("one")),
        test.subscribe(request("two")),
        with_session.boxed(),
    ];
    assert!(poll(&mut all[2]).is_none());
    test.send(1);
    for responses in &mut all {
        let response = poll(responses).unwrap();
        let expected = value!({ "job": { "number": 1, "sees": null } });
        assert_eq!(read(&response), expected);
        let [err] = &response.errors[..] else {
            panic!("{:?}", response.errors)
        };
        // The error for data that nobody put there.
        assert!(err.message.ends_with("Viewer` does not exist."), "{err}");
        let path = [
            PathSegment::Field("job".into()),
            PathSegment::Field("sees".into()),
        ];
        assert_eq!(err.path(), path);
    }
    assert_eq!(test.seen.take_calls(), [1]);
}

/// What is made for a scope is there for each event of a shared field, whether others have the
/// answer too or not.
#[test]
fn a_subscriber_on_its_own_has_the_data_of_its_scope() {
    // In a group, and without room for one.
    for groups in [1, 0] {
        let options =
            SharedOptions::new(8, Lag::Skip)
                .max_groups(groups)
                .data(|tenant: &Tenant| {
                    let mut data = Data::default();
                    data.insert(Made(format!("for {}", tenant.0)));
                    data
                });
        let test = Test::with(options, |schema| schema);
        let request = |query: &str| Request::new(query).data(Tenant("a")).data(Viewer("one"));
        let mut plain = test.subscribe(request("subscription { scoped { tenant made } }"));
        // This one is never in a group.
        let query = "subscription { scoped { tenant made viewer } }";
        let mut marked = test.subscribe(request(query));
        test.send(1);
        let expected = value!({ "scoped": { "tenant": "a", "made": "for a" } });
        assert_eq!(data(&mut plain), expected);
        let expected = value!({ "scoped": { "tenant": "a", "made": "for a", "viewer": "one" } });
        assert_eq!(data(&mut marked), expected);
    }
}

/// The data of a request is there only outside of a group. So a resolver that reads it needs
/// `shared = false`, with which it is there always.
#[test]
fn data_of_a_request_needs_the_mark() {
    for (field, groups, expected) in [
        ("sees", 1, Value::Null),
        ("sees", 0, value!("one")),
        ("viewer", 1, value!("one")),
        ("viewer", 0, value!("one")),
    ] {
        let options = SharedOptions::new(8, Lag::Skip).max_groups(groups);
        let test = Test::with(options, |schema| schema);
        let query = format!("subscription {{ job {{ of: {field} }} }}");
        let mut one = test.subscribe(Request::new(query).data(Viewer("one")));
        test.send(1);
        let response = poll(&mut one).unwrap();
        assert_eq!(read(&response), value!({ "job": { "of": expected } }));
    }
}

/// Each of these is resolved for each subscriber, with its own data.
#[test]
fn what_is_not_the_same_for_all_is_not_shared() {
    let test = Test::new();
    for (selection, one, two) in [
        ("viewer", value!("admin"), value!("two")),
        // The guard.
        ("secret", value!(1), value!(null)),
        // Below a fragment and an interface, one of whose types is marked.
        (
            "asNode { ... { id } }",
            value!({ "id": 1 }),
            value!({ "id": 1 }),
        ),
    ] {
        let query = format!("subscription {{ job {{ number of: {selection} }} }}");
        let request = |name| Request::new(&query).data(Viewer(name));
        let mut first = test.subscribe(request("admin"));
        let mut second = test.subscribe(request("two"));
        test.send(1);
        let first = poll(&mut first).unwrap();
        assert_eq!(first.errors, [], "{selection}");
        let expected = value!({ "job": { "number": 1, "of": one } });
        assert_eq!(read(&first), expected);
        let second = poll(&mut second).unwrap();
        let messages: Vec<_> = second.errors.iter().map(|err| &*err.message).collect();
        let refused: &[&str] = if selection == "secret" {
            &["not for you"]
        } else {
            &[]
        };
        assert_eq!(messages, refused);
        let expected = value!({ "job": { "number": 1, "of": two } });
        assert_eq!(read(&second), expected);
        assert_eq!(test.seen.take_calls(), [1, 1], "{selection}");
    }
}

#[test]
fn the_check_says_what_is_shared() {
    let test = Test::new();
    let differs = |field: &str, cause: &str| {
        Err(format!(
            "the field `{field}` is not the same for all subscribers: {cause}"
        ))
    };
    let per_subscriber = |field: &str| differs(field, "it is marked with `shared = false`");
    let guarded = |field: &str| differs(field, "it has a guard");
    for (query, expected) in [
        (NUMBER, Ok(())),
        (
            "subscription { job { __typename open { id } ofSchema } }",
            Ok(()),
        ),
        // The guard of the field is asked for each subscriber anyway.
        ("subscription { guarded(atMost: 1) { number } }", Ok(())),
        ("subscription { job { number @skip(if: true) } }", Ok(())),
        (
            "subscription { job { viewer } }",
            per_subscriber("Job.viewer"),
        ),
        ("subscription { job { secret } }", guarded("Job.secret")),
        (
            "subscription { job { ...A } } fragment A on Job { number ...B } \
             fragment B on Job { viewer }",
            per_subscriber("Job.viewer"),
        ),
        (
            "subscription { job { asNode { id } } }",
            per_subscriber("Node.id"),
        ),
        (
            "subscription { job { asNode { ... on Open { id } } } }",
            Ok(()),
        ),
        (
            "subscription { job { asNode { ... on Own { id } } } }",
            per_subscriber("Own.id"),
        ),
        // The guard of a struct is that of its `ComplexObject` too.
        ("subscription { behind { plain } }", guarded("Behind.plain")),
        (
            "subscription { behind { complex } }",
            guarded("Behind.complex"),
        ),
        // A part is marked in the object that has it.
        ("subscription { parts { open } }", Ok(())),
        ("subscription { parts { id } }", per_subscriber("Parts.id")),
        (
            "subscription { unshared { number } }",
            Err("the field `Subscription.unshared` has no `#[graphql(shared)]`".into()),
        ),
        (
            "{ node { id } }",
            Err("it is not a subscription with one field".into()),
        ),
    ] {
        let check = test.check(query).map_err(|why| why.to_string());
        assert_eq!(check, expected, "{query}");
    }
    let Err(NotShared::Refused(errors)) = test.check("subscription { job { nothing } }") else {
        panic!("there is no such field")
    };
    assert_eq!(errors[0].code, Some(ErrorCode::ValidationFailed));
    // An application can decide on the cause.
    let cause = |query: &str| match test.check(query) {
        Err(NotShared::PerSubscriber { cause, .. }) => cause,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        cause("subscription { job { viewer } }"),
        PerSubscriberCause::Marked
    );
    assert_eq!(
        cause("subscription { job { secret } }"),
        PerSubscriberCause::Guard
    );
}

/// The subscriptions that run have the document of a text together, also without a cache.
#[test]
fn a_document_cache_is_not_needed() {
    let hubs = Test::new().hubs;
    let test = Test {
        schema: Schema::build(Query, EmptyMutation, Subscription(hubs.clone()))
            .finish()
            .unwrap(),
        hubs,
        ..Test::new()
    };
    assert_eq!(test.check(NUMBER), Ok(()));
    let mut all = test.subscribe_all(3, NUMBER);
    // Another text is another document.
    all.push(test.subscribe("subscription { job { number  } }"));
    test.send(1);
    for responses in &mut all {
        assert_eq!(data(responses), number("job", 1));
    }
    assert_eq!(test.seen.take_calls(), [1, 1]);
}

/// Gives a document of its own for each request.
struct Replaces;

impl ExtensionFactory for Replaces {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }

    fn event_sharing(&self) -> EventSharing {
        EventSharing::WithoutResolve
    }
}

impl Extension for Replaces {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<parser::types::ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            Ok(Arc::new((*document).clone()))
        })
    }
}

/// Nobody knows whether what an extension made is the same for the next request.
#[test]
fn a_document_of_an_extension_is_not_shared() {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with(options, |schema| schema.extension(Replaces));
    assert_eq!(test.check(NUMBER), Err(NotShared::DocumentNotKept));
    let mut all = test.subscribe_all(2, NUMBER);
    test.send(1);
    for responses in &mut all {
        assert_eq!(data(responses), number("job", 1));
    }
    assert_eq!(test.seen.take_calls(), [1, 1]);
}

/// The guard and the arguments of the field belong to one subscriber.
#[test]
fn the_field_itself_is_asked_for_each_subscriber() {
    let test = Test::new();
    let query = "subscription($n: Int) { guarded(atMost: $n) { number } }";
    let request = |name| Request::new(query).data(Viewer(name));
    let mut refused = test.schema.execute_stream(request("two")).boxed();
    let response = poll(&mut refused).unwrap();
    assert_eq!(response.errors[0].message, "not for you");
    assert!(is_over(&mut refused));
    let mut all = [
        test.subscribe(request("admin")),
        test.subscribe(request("admin")),
    ];
    test.send(3);
    for responses in &mut all {
        assert_eq!(data(responses), number("guarded", 3));
    }
    assert_eq!(test.seen.take_calls(), [3]);
}

const LATER: &str = "subscription { job { later } }";

#[test]
fn who_leaves_strands_nobody() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, LATER);
    test.send(1);
    assert!(all.iter_mut().all(|one| poll(one).is_none()));
    assert_eq!((test.seen.take_calls(), test.seen.waiting()), (vec![1], 1));
    // This is the one that began.
    drop(all.remove(0));
    assert!(!Tasks::run());
    assert_eq!(test.seen.waiting(), 1);
    test.gate.add_permits(1);
    for responses in &mut all {
        assert_eq!(data(responses), value!({ "job": { "later": 1 } }));
    }
    assert_eq!((test.seen.take_calls(), test.seen.waiting()), (vec![], 0));
}

/// A subscriber with a task of its own, which asks only when it was woken.
struct Task {
    responses: Responses,
    wakes: Arc<Wakes>,
    seen: usize,
}

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Task {
    fn new(responses: Responses) -> Self {
        let mut task = Self {
            responses,
            wakes: Arc::default(),
            seen: 0,
        };
        assert!(task.poll().is_none());
        task
    }

    fn wakes(&self) -> usize {
        self.wakes.0.load(Ordering::SeqCst)
    }

    fn poll(&mut self) -> Option<Response> {
        self.seen = self.wakes();
        let waker = Waker::from(self.wakes.clone());
        let mut cx = TaskContext::from_waker(&waker);
        match self.responses.as_mut().poll_next(&mut cx) {
            Poll::Ready(response) => Some(response.expect("there is a next one")),
            Poll::Pending => None,
        }
    }

    fn run(&mut self) -> Option<Response> {
        (self.wakes() > self.seen).then(|| self.poll()).flatten()
    }
}

/// What a resolver waits for wakes the task of the hub, and no subscriber.
#[test]
fn a_step_wakes_no_subscriber() {
    let test = Test::new();
    let query = "subscription { job { steps } }";
    let all = test.subscribe_all(100, query);
    let mut all: Vec<_> = all.into_iter().map(Task::new).collect();
    let before: usize = all.iter().map(Task::wakes).sum();
    test.send(10);
    assert!(all.iter_mut().all(|one| one.run().is_none()));
    // One task for all of them.
    assert_eq!(Tasks::count(), 1);
    for _ in 0..10 {
        assert!(all.iter_mut().all(|one| one.run().is_none()));
        test.gate.add_permits(1);
        Tasks::run();
    }
    for one in &mut all {
        let response = one.run().expect("it was woken");
        assert_eq!(read(&response), value!({ "job": { "steps": 10 } }));
    }
    assert_eq!((test.seen.take_calls(), Tasks::count()), (vec![10], 0));
    // Each was woken for the event, and for the answer.
    let wakes: usize = all.iter().map(Task::wakes).sum();
    assert_eq!(wakes - before, 2 * 100);
}

#[test]
fn the_work_is_dropped_with_the_last_who_waits() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, LATER);
    test.send(1);
    // The third one has not asked for it.
    assert!(all.iter_mut().take(2).all(|one| poll(one).is_none()));
    assert_eq!(test.seen.waiting(), 1);
    drop(all.remove(0));
    drop(all.remove(0));
    assert!(!Tasks::run());
    assert_eq!(test.seen.waiting(), 1);
    drop(all);
    // The task is woken, and has nothing to do any more.
    assert!(Tasks::run());
    assert_eq!((test.seen.take_calls(), test.seen.waiting()), (vec![1], 0));
    assert_eq!(Tasks::count(), 0);
    // The hub goes on.
    let mut next = test.subscribe(NUMBER);
    test.send(2);
    assert_eq!(data(&mut next), number("job", 2));
}

/// A slow one gets the events in their order, and holds up nobody.
#[test]
fn who_is_behind_skips_what_is_no_longer_kept() {
    let test = Test::with(SharedOptions::new(3, Lag::Skip), |schema| schema);
    let (mut fast, mut slow) = (test.subscribe(NUMBER), test.subscribe(NUMBER));
    for event in 1..=6 {
        test.send(event);
        assert_eq!(data(&mut fast), number("job", event));
    }
    assert_eq!(test.seen.take_calls(), [1, 2, 3, 4, 5, 6]);
    for event in 4..=6 {
        assert_eq!(data(&mut slow), number("job", event));
    }
    assert!(poll(&mut slow).is_none());
    // The answers were kept with the events.
    assert!(test.seen.take_calls().is_empty());
    assert_eq!(test.hubs.jobs.stats().events_lagged, 3);
}

/// The answers have a bound of their own, whatever the capacity is. It is not one of the events.
#[test]
fn answers_that_are_too_long_together_are_not_kept() {
    // Each answer has some 1,020 bytes.
    let options = SharedOptions::new(100, Lag::Skip).max_bytes(3_500);
    let test = Test::with(options, |schema| schema);
    let query = "subscription { job { text number } }";
    let (mut fast, mut slow) = (test.subscribe(query), test.subscribe(query));
    let text = |number: i32| {
        let text = "x".repeat(1_000);
        from_json(serde_json::json!({ "job": { "text": text, "number": number } }))
    };
    let send = |test: &Test, number: i32| {
        let job = Job {
            text: 1_000,
            ..test.job(number)
        };
        test.hubs.jobs.send(job).unwrap();
    };
    for event in 1..=10 {
        send(&test, event);
        assert_eq!(data(&mut fast), text(event));
    }
    test.seen.take_calls();
    for event in 1..=10 {
        assert_eq!(data(&mut slow), text(event));
    }
    assert!(poll(&mut slow).is_none());
    // The last three were kept. The others are resolved once more, by two fields each.
    let again: Vec<_> = (1..=7).flat_map(|event| [event; 2]).collect();
    assert_eq!(test.seen.take_calls(), again);
    // What all have taken does not count.
    for event in 11..=20 {
        send(&test, event);
        assert_eq!(data(&mut fast), text(event));
        assert_eq!(data(&mut slow), text(event));
        assert_eq!(test.seen.take_calls(), [event; 2]);
    }
    drop((fast, slow));
    // Nor is one kept that is too long alone.
    let test = Test::with(SharedOptions::new(100, Lag::End).max_bytes(1), |schema| {
        schema
    });
    let (mut fast, mut slow) = (test.subscribe(query), test.subscribe(query));
    send(&test, 1);
    assert_eq!(data(&mut fast), text(1));
    assert_eq!(data(&mut slow), text(1));
    assert_eq!(test.seen.take_calls(), [1; 4]);
    assert_eq!(test.hubs.jobs.stats().events_lagged, 0);
}

/// What the subscribers of one scope or one group ask for costs those of another neither events
/// nor answers.
#[test]
fn long_answers_take_nothing_from_others() {
    let long = "subscription { scoped { number a: text b: text c: text } }";
    let short = "subscription { scoped { number } }";
    for tenants in [["a", "b"], ["a", "a"]] {
        let options = SharedOptions::new(8, Lag::End).max_bytes(1_000);
        let test = Test::with(options, |schema| schema);
        let subscribe =
            |query: &str, at: usize| test.subscribe(Request::new(query).data(Tenant(tenants[at])));
        // Of each there is one that is slow.
        let mut long = [0; 2].map(|at| subscribe(long, at));
        let mut short = [1; 2].map(|at| subscribe(short, at));
        for event in 1..=8 {
            let job = Job {
                text: 300,
                ..test.job(event)
            };
            test.hubs.jobs.send(job).unwrap();
            assert!(poll(&mut long[0]).is_some());
            assert_eq!(data(&mut short[0]), number("scoped", event));
        }
        test.seen.take_calls();
        for event in 1..=8 {
            assert_eq!(data(&mut short[1]), number("scoped", event));
        }
        // All of them were kept.
        assert_eq!(test.seen.take_calls(), [0; 0]);
        for event in 1..=8 {
            let of = read(&poll(&mut long[1]).unwrap()).to_string();
            assert!(of.contains(&format!("number: {event}")), "{of}");
        }
        assert_eq!(test.hubs.jobs.stats().events_lagged, 0);
    }
}

/// All topics of a hub have a bound together, and nothing is left when they are gone.
#[test]
fn the_answers_of_all_topics_have_a_bound() {
    let options = SharedOptions::new(8, Lag::End)
        .max_bytes(4_000)
        .max_total_bytes(9_000);
    let test = Test::with(options, |schema| schema);
    let query = |id| format!("subscription {{ topic(id: {id}) {{ text }} }}");
    let subscribe = || Vec::from_iter((1..=10).map(|id| test.subscribe(query(id))));
    let (mut fast, mut slow) = (subscribe(), subscribe());
    let stats = || test.hubs.topics.stats();
    for id in 1..=10 {
        for _ in 0..8 {
            let job = Job {
                text: 1_000,
                ..test.job(id)
            };
            test.hubs.topics.send(&id, job).unwrap();
            assert!(poll(&mut fast[id as usize - 1]).is_some());
            assert!(stats().answer_bytes <= 9_000);
        }
    }
    // There is no room for another one.
    assert!((8_000..9_000).contains(&stats().answer_bytes));
    assert!(stats().answers_refused > 0);
    for responses in &mut slow {
        for _ in 0..8 {
            assert_eq!(poll(responses).unwrap().errors, []);
        }
    }
    assert_eq!((stats().events_lagged, stats().answer_bytes), (0, 0));
}

/// How long the answers of one topic may be, and what one subscriber remembers.
const MOST: usize = 2_000;

fn remembering() -> Test {
    let options = SharedOptions::new(8, Lag::Skip).max_bytes(MOST).distinct();
    Test::with(options, |schema| schema)
}

/// Whether others have used up the room of the hub or not, a group resolves an event once.
#[test]
fn another_client_does_not_undo_the_sharing_of_a_group() {
    for has_other in [false, true] {
        let test = remembering();
        let _other = has_other.then(|| test.use_up(4 * MOST, MOST));
        let mut all = Vec::from_iter((0..5).map(|_| test.subscribe_as(2, 1, "text")));
        test.send_long(1, 7, 200);
        for one in &mut all {
            assert_eq!(poll(one).unwrap().errors, []);
        }
        assert_eq!(test.seen.take_calls(), [7], "{has_other}");
        assert!(test.hubs.topics.stats().answer_bytes <= 4 * MOST);
    }
}

/// Nor is a subscriber sent the same answer twice because of them.
#[test]
fn another_client_repeats_no_answer_of_a_subscriber() {
    for has_other in [false, true] {
        let test = remembering();
        let _other = has_other.then(|| test.use_up(4 * MOST, MOST));
        let mut one = test.subscribe_as(2, 1, "text");
        test.send_long(1, 7, 200);
        assert!(poll(&mut one).is_some());
        test.send_long(1, 8, 200);
        assert!(poll(&mut one).is_none(), "{has_other}");
    }
}

/// What is there is kept too when others come later and want all of the room.
#[test]
fn who_has_little_keeps_it() {
    let test = remembering();
    let (mut fast, mut slow) = (
        test.subscribe_as(2, 1, "number text"),
        test.subscribe_as(2, 1, "number text"),
    );
    for number in 1..=3 {
        test.send_long(1, number, 200);
        assert!(poll(&mut fast).is_some());
    }
    let refused = |test: &Test| test.hubs.topics.stats().answers_refused;
    assert_eq!(refused(&test), 0);
    let mut others = test.use_up(4 * MOST, MOST);
    // Each of the others is sent as much again.
    for (id, one) in (100..).zip(&mut others) {
        test.send_long(id, id, MOST - 50);
        assert!(poll(one).is_some());
        assert!(test.hubs.topics.stats().answer_bytes <= 4 * MOST);
    }
    assert!(refused(&test) > 0);
    test.seen.take_calls();
    for _ in 1..=3 {
        assert_eq!(poll(&mut slow).unwrap().errors, []);
    }
    assert_eq!(test.seen.take_calls(), [0; 0]);
}

/// What others of the group remember is not of the room of the one that was first.
#[test]
fn a_subscriber_has_room_for_what_it_remembers_itself() {
    for others in [0, 3] {
        let options = SharedOptions::new(8, Lag::Skip).delivery(Delivery::Latest);
        let options = options.distinct().max_bytes(400).max_total_bytes(100_000);
        let test = Test::with(options, |schema| schema);
        let mut first = test.subscribe_as(1, 1, "text");
        let mut stay = Vec::new();
        for event in 1..=3 {
            // It takes this event, and then nothing more.
            let mut other = (event <= others).then(|| test.subscribe_as(2, 1, "text"));
            test.send_long(1, event, 120 + event as usize);
            assert!(poll(&mut first).is_some());
            if let Some(other) = &mut other {
                assert!(poll(other).is_some());
            }
            stay.extend(other);
        }
        test.send_long(1, 4, 123);
        assert!(poll(&mut first).is_none(), "{others}");
    }
}

/// What a resolver did before it panicked is done once, however long the answers after it are.
#[test]
fn a_resolver_that_panicked_is_not_called_again() {
    let options = SharedOptions::new(8, Lag::Skip).max_bytes(400);
    let test = Test::with(options, |schema| schema);
    let [mut fast, mut slow] = [(); 2].map(|()| test.subscribe_as(1, 1, "panics text"));
    for number in [13, 1, 2, 3, 4] {
        test.send_long(1, number, 120);
        let failed = !poll(&mut fast).unwrap().errors.is_empty();
        assert_eq!(failed, number == 13);
    }
    let calls = test.seen.take_calls();
    assert_eq!(calls.iter().filter(|it| **it == 13).count(), 1);
    let code = &poll(&mut slow).unwrap().errors[0].code;
    assert_eq!(*code, Some(ErrorCode::SharedEventFailed));
    assert_eq!(test.seen.take_calls(), [0; 0]);
}

/// One answer that has more than the bound takes no other one with it, of any event.
#[test]
fn an_answer_that_is_too_long_alone_takes_nothing() {
    let options = SharedOptions::new(8, Lag::End).max_bytes(1_000);
    let test = Test::with(options, |schema| schema);
    let query = "subscription { job { number text } }";
    let (mut fast, mut slow) = (test.subscribe(query), test.subscribe(query));
    for (event, text) in [(1, 10), (2, 2_000), (3, 10)] {
        let job = Job {
            text,
            ..test.job(event)
        };
        test.hubs.jobs.send(job).unwrap();
        assert!(poll(&mut fast).is_some());
    }
    test.seen.take_calls();
    for _ in 1..=3 {
        assert_eq!(poll(&mut slow).unwrap().errors, []);
    }
    assert_eq!(test.seen.take_calls(), [2, 2]);
    assert!(poll(&mut slow).is_none());
}

#[test]
fn who_is_behind_can_be_ended() {
    let test = Test::with(SharedOptions::new(2, Lag::End), |schema| schema);
    let own = "subscription { job { number of: ofSchema } }";
    let viewer = "subscription { job { viewer } }";
    let (mut fast, mut even) = (test.subscribe(NUMBER), test.subscribe(NUMBER));
    let mut slow = [
        test.subscribe(NUMBER),
        test.subscribe(own),
        // This one resolves its events itself.
        test.subscribe(Request::new(viewer).data(Viewer("one"))),
    ];
    for event in 1..=3 {
        test.send(event);
        assert_eq!(data(&mut fast), number("job", event));
        if event == 1 {
            assert_eq!(data(&mut even), number("job", event));
        }
    }
    // As far behind as there are events.
    assert_eq!(data(&mut even), number("job", 2));
    for responses in &mut slow {
        let response = poll(responses).unwrap();
        assert_eq!(response.data, Value::Null);
        let [err] = &response.errors[..] else {
            panic!("{:?}", response.errors)
        };
        assert_eq!(err.code, Some(ErrorCode::SubscriptionLagged));
        assert_eq!(err.path(), [PathSegment::Field("job".into())]);
        assert!(is_over(responses));
    }
    assert_eq!(data(&mut even), number("job", 3));
    test.send(4);
    assert_eq!(data(&mut fast), number("job", 4));
}

#[test]
fn a_topic_has_so_many_groups() {
    let options = SharedOptions::new(8, Lag::Skip).max_groups(2);
    let test = Test::with(options, |schema| schema);
    let query = |name: &str| format!("subscription {{ job {{ {name}: number }} }}");
    let names = ["a", "b", "c", "c", "a"];
    let mut all = names.map(|name| test.subscribe(query(name)));
    test.send(1);
    for (name, responses) in names.iter().zip(&mut all) {
        let expected = serde_json::json!({ "job": { *name: 1 } });
        assert_eq!(data(responses), from_json(expected));
    }
    // Both of `c` do it themselves.
    assert_eq!(test.seen.take_calls(), [1; 4]);
    // There is room again once a group is gone.
    drop(all);
    let mut all = ["c", "c"].map(|name| test.subscribe(query(name)));
    test.send(2);
    assert!(all.iter_mut().all(|responses| poll(responses).is_some()));
    assert_eq!(test.seen.take_calls(), [2]);
}

/// A document keeps eight ways to run it, and there is one more.
#[test]
fn a_group_is_the_same_after_other_conditions() {
    let test = Test::new();
    let query = "subscription($a: Boolean!, $b: Boolean!, $c: Boolean!, $d: Boolean!) \
        { job { number a: __typename @include(if: $a) b: __typename @include(if: $b) \
          c: __typename @include(if: $c) d: __typename @include(if: $d) } }";
    let request = |bits: u8| {
        let is = |bit: u8| bits & bit != 0;
        let variables = value!({ "a": (is(1)), "b": (is(2)), "c": (is(4)), "d": (is(8)) });
        Request::new(query).variables(Variables::from_value(variables))
    };
    let all = (0..9).chain([0]).map(|bits| test.subscribe(request(bits)));
    let mut all: Vec<_> = all.collect();
    test.send(1);
    let mut answers = all.iter_mut().map(data);
    let first = answers.next().unwrap();
    assert_eq!(first, number("job", 1));
    assert_eq!(answers.next_back().unwrap(), first);
    assert_eq!(answers.count(), 8);
    assert_eq!(test.seen.take_calls(), [1; 9]);
}

/// The groups of one scope are not in the way of those of another one.
#[test]
fn each_scope_has_its_groups() {
    const TENANTS: [&str; 5] = ["a", "b", "c", "d", "e"];
    let calls = |options: SharedOptions<Job>| {
        let test = Test::with(options.max_groups(2), |schema| schema);
        let query = |name: &str| format!("subscription {{ scoped {{ {name}: number }} }}");
        let mut all = Vec::new();
        for tenant in TENANTS {
            for name in ["x", "y", "x", "y"] {
                all.push(test.subscribe(Request::new(query(name)).data(Tenant(tenant))));
            }
        }
        test.send(1);
        assert!(all.iter_mut().all(|one| poll(one).is_some()));
        let stats = test.hubs.jobs.stats();
        (
            test.seen.take_calls().len(),
            stats.groups,
            stats.members_alone,
        )
    };
    let options = SharedOptions::new(8, Lag::Skip);
    assert_eq!(calls(options.clone()), (10, 10, 0));
    // There is a bound for the scopes too.
    assert_eq!(calls(options.max_scopes(2)), (4 + 12, 4, 12));
}

/// The sockets of a connection for each of these, with as many subscriptions as it says.
fn connect(test: &Test, queries: &[Vec<String>]) -> Vec<Socket> {
    let connect = |queries: &Vec<String>| {
        let init = serde_json::json!({ "type": "connection_init" });
        let subscribe = queries.iter().enumerate().map(|(id, query)| {
            let payload = serde_json::json!({ "query": query });
            serde_json::json!({ "type": "subscribe", "id": id.to_string(), "payload": payload })
        });
        let messages: Vec<_> = [init].into_iter().chain(subscribe).collect();
        let messages = messages.into_iter().map(|message| message.to_string());
        let messages = stream::iter(messages).chain(stream::pending());
        let protocol = WebSocketProtocols::GraphqlTransportWs;
        let mut socket = Socket::new(test.schema.clone(), messages, protocol);
        assert!(socket.next().now_or_never().is_some());
        socket
    };
    queries.iter().map(connect).collect()
}

/// What the connection is sent before it waits.
fn sent(socket: &mut Socket) -> Vec<String> {
    let mut sent = Vec::new();
    loop {
        match socket.next().now_or_never() {
            Some(message) => sent.push(message.unwrap().into_text().unwrap()),
            None if Tasks::run() => {}
            None => return sent,
        }
    }
}

/// Whoever asks for the same in a hundred ways leaves room for others.
#[test]
fn a_connection_makes_few_of_the_groups() {
    let options = SharedOptions::new(8, Lag::Skip).max_groups(16);
    let test = Test::with(options, |schema| schema);
    let query = |at| format!("subscription {{ job {{ n{at}: number }} }}");
    let [first, second] = [0..100, 98..101].map(|queries| queries.map(query).collect::<Vec<_>>());
    let mut first = connect(&test, &[first]);
    assert_eq!(sent(&mut first[0]), [""; 0]);
    // An eighth of the groups.
    let stats = test.hubs.jobs.stats();
    assert_eq!(
        (stats.groups, stats.members, stats.members_alone),
        (2, 100, 98)
    );
    let mut second = connect(&test, &[second]);
    assert_eq!(sent(&mut second[0]), [""; 0]);
    let stats = test.hubs.jobs.stats();
    assert_eq!(
        (stats.groups, stats.members, stats.members_alone),
        (4, 103, 99)
    );
    // The first one is in none of those that the second one made, also once there is an event.
    test.send(1);
    assert_eq!(
        (sent(&mut first[0]).len(), sent(&mut second[0]).len()),
        (100, 3)
    );
    let stats = test.hubs.jobs.stats();
    assert_eq!(
        (stats.groups, stats.members, stats.members_alone),
        (4, 103, 99)
    );
    drop((first, second));
    let stats = test.hubs.jobs.stats();
    assert_eq!((stats.topics, stats.groups, stats.members), (0, 0, 0));
    assert_eq!(stats.members_alone, 0);
}

/// A client over one connection that says something now and then.
struct Client {
    socket: Socket,
    sender: futures_channel::mpsc::UnboundedSender<String>,
}

impl Client {
    fn new(test: &Test) -> Self {
        Self::with(test, Data::default())
    }

    fn with(test: &Test, data: Data) -> Self {
        let (sender, receiver) = futures_channel::mpsc::unbounded();
        let messages = receiver.chain(stream::pending());
        let protocol = WebSocketProtocols::GraphqlTransportWs;
        let socket = Socket::new(test.schema.clone(), messages, protocol);
        let socket = socket.connection_data(data);
        let mut client = Self { socket, sender };
        client.say(serde_json::json!({ "type": "connection_init" }));
        assert_eq!(sent(&mut client.socket).len(), 1);
        client
    }

    fn say(&self, message: serde_json::Value) {
        self.sender.unbounded_send(message.to_string()).unwrap();
    }

    /// Says how many messages came, of which there are none if all goes well.
    fn subscribe(&mut self, id: i32, query: &str) -> usize {
        let payload = serde_json::json!({ "query": query });
        let message = serde_json::json!({
            "type": "subscribe", "id": id.to_string(), "payload": payload
        });
        self.say(message);
        sent(&mut self.socket).len()
    }

    fn complete(&mut self, id: i32) {
        self.say(serde_json::json!({ "type": "complete", "id": id.to_string() }));
        assert_eq!(sent(&mut self.socket), [""; 0]);
    }
}

/// What a connection has left does not count for it, whoever is still there.
#[test]
fn a_connection_that_left_makes_others() {
    let options = SharedOptions::new(8, Lag::Skip)
        .max_topics(100)
        .max_groups(16);
    let test = Test::with(options, |schema| schema);
    let (mut first, mut second) = (Client::new(&test), Client::new(&test));
    let topic = |id: i32| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    for id in 0..16 {
        assert_eq!(first.subscribe(id, &topic(id)), 0);
        assert_eq!(second.subscribe(id, &topic(id)), 0);
    }
    (0..16).for_each(|id| first.complete(id));
    let stats = test.hubs.topics.stats();
    assert_eq!((stats.topics, stats.members), (16, 16));
    for id in 16..32 {
        assert_eq!(first.subscribe(id, &topic(id)), 0);
    }
    assert_eq!(test.hubs.topics.stats().topics, 32);
    // No more than its share, as before.
    assert_eq!(first.subscribe(32, &topic(32)), 1);
    // Nor can it go to one that is there.
    assert_eq!(first.subscribe(33, &topic(0)), 1);
    first.complete(16);
    assert_eq!(first.subscribe(34, &topic(34)), 0);
    // The second one is alone with those that the first one made.
    assert_eq!(second.subscribe(35, &topic(35)), 1);

    // The same for the groups of a topic, two of which are for one connection.
    let group = |id: i32| format!("subscription {{ job {{ n{id}: number }} }}");
    for id in 100..102 {
        assert_eq!(first.subscribe(id, &group(id)), 0);
        assert_eq!(second.subscribe(id, &group(id)), 0);
        first.complete(id);
    }
    let alone = || test.hubs.jobs.stats().members_alone;
    for id in 102..104 {
        assert_eq!(first.subscribe(id, &group(id)), 0);
    }
    assert_eq!((test.hubs.jobs.stats().groups, alone()), (4, 0));
    assert_eq!(first.subscribe(104, &group(104)), 0);
    assert_eq!(second.subscribe(105, &group(105)), 0);
    assert_eq!((test.hubs.jobs.stats().groups, alone()), (4, 2));
}

/// The application says who a client is that the hub does not know.
#[test]
fn a_client_without_a_connection_makes_few_of_the_topics() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(100);
    let test = Test::with(options, |schema| schema);
    let subscribe = |user, id| {
        let query = format!("subscription {{ topic(id: {id}) {{ number }} }}");
        let request = Request::new(query).data(User(user));
        test.schema.execute_stream(request).boxed()
    };
    let refused = |responses: &mut BoxStream<'static, Response>| {
        let response = poll(responses)?;
        let code = &response.errors[0].code;
        assert_eq!(*code, Some(ErrorCode::TooManySubscriptionTopics));
        assert!(matches!(responses.next().now_or_never(), Some(None)));
        Some(())
    };
    let mut first = Vec::from_iter((0..16).map(|id| subscribe(1, id)));
    assert!(first.iter_mut().all(|one| refused(one).is_none()));
    assert!(refused(&mut subscribe(1, 16)).is_some());
    assert_eq!(test.hubs.topics.stats().topics, 16);
    // Another one has room, and the first one cannot go where that is, but where it is itself.
    let mut other = subscribe(2, 16);
    assert!(refused(&mut other).is_none());
    assert!(refused(&mut subscribe(1, 16)).is_some());
    assert!(refused(&mut subscribe(1, 0)).is_none());
    // What it has left does not count.
    first.pop();
    assert!(refused(&mut subscribe(1, 17)).is_none());
    // Over WebSockets it is the same client on each connection.
    let mut data = Data::default();
    data.insert(User(1));
    let mut client = Client::with(&test, data);
    let topic = |id| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    assert_eq!(client.subscribe(1, &topic(18)), 0);
    assert_eq!(client.subscribe(2, &topic(19)), 1);
    client.complete(1);
    // The last one says who a stream is for.
    let stream = |id| test.hubs.topics.subscribe(&id).for_client(User(1));
    let mut full = stream(19);
    assert!(refused(&mut subscribe(1, 20)).is_some());
    full = full.for_client(User(3));
    assert!(refused(&mut subscribe(1, 20)).is_none());
    assert!(full.next().now_or_never().is_none());
    let _last = stream(20);
    assert!(stream(21).next().now_or_never().unwrap().unwrap().is_err());
}

/// Nor does it use up the topics.
fn shared_out() -> Test {
    let options = SharedOptions::new(8, Lag::Skip);
    Test::with(options.max_topics(100).max_groups(16), |schema| schema)
}

fn is_refused_stream(stream: &mut SharedStream<Job>) -> bool {
    matches!(stream.next().now_or_never(), Some(Some(Err(_))))
}

/// A client is not somebody else to itself.
#[test]
fn a_client_with_its_share_makes_no_topic_with_two_at_once() {
    let test = shared_out();
    let _all = Vec::from_iter((0..16).map(|id| test.stream_of(1, id)));
    assert!(is_refused_stream(&mut test.stream_of(1, 16)));
    // Both have subscribed before the hub is told who they are.
    let two = [(); 2].map(|()| test.hubs.topics.subscribe(&17));
    let mut two = two.map(|one| one.for_client(User(1)));
    assert_eq!(two.each_mut().map(is_refused_stream), [true; 2]);
    assert_eq!(test.hubs.topics.stats().topics, 16);
}

/// To say the same again changes nothing.
#[test]
fn a_client_can_be_named_twice() {
    let test = shared_out();
    let mut all = Vec::from_iter((0..16).map(|id| test.stream_of(1, id)));
    let mut last = all.pop().unwrap().for_client(User(1));
    assert!(last.next().now_or_never().is_none());
    // It still counts once.
    drop(last);
    assert!(!is_refused_stream(&mut test.stream_of(1, 16)));
}

/// Two of them leave room for a third one.
#[test]
fn two_clients_do_not_take_all_of_the_topics() {
    let test = shared_out();
    let mut stay = Vec::new();
    for from in (0..100).step_by(10) {
        let ids = from..from + 10;
        let made = Vec::from_iter(ids.clone().map(|id| test.stream_of(1, id)));
        stay.extend(ids.map(|id| test.stream_of(2, id)));
        drop(made);
    }
    assert_eq!(test.hubs.topics.stats().topics, 16);
    let mut third = test.stream_of(3, 1_000);
    assert!(third.next().now_or_never().is_none());
}

/// The same for the groups of a topic, of which a client is in two.
#[test]
fn two_clients_do_not_take_all_of_the_groups() {
    let test = shared_out();
    let group = |user, at| test.subscribe_as(user, 1, &format!("n{at}: number"));
    let mut stay = Vec::new();
    for at in 0..16 {
        let made = group(1, at);
        stay.push(group(2, at));
        drop(made);
    }
    let stats = || test.hubs.topics.stats();
    assert_eq!((stats().groups, stats().members_alone), (2, 14));
    let _third = group(3, 100);
    assert_eq!((stats().groups, stats().members_alone), (3, 14));
    // In a group that it is in, there may be as many of it as it likes.
    let _more = group(2, 0);
    assert_eq!((stats().groups, stats().members_alone), (3, 14));
}

/// Who has room again is in a group again, whether the one it left is still there or not.
#[test]
fn who_leaves_a_group_has_room_for_another_one() {
    for other_stays in [false, true] {
        // Each client is in two of them.
        let test = shared_out();
        let first = test.subscribe_as(1, 1, "a: number");
        let _second = test.subscribe_as(1, 1, "b: number");
        let _other = other_stays.then(|| test.subscribe_as(2, 1, "a: number"));
        let mut third = test.subscribe_as(1, 1, "c: number");
        assert_eq!(test.hubs.topics.stats().members_alone, 1);
        drop(first);
        test.send_long(1, 1, 1);
        assert!(poll(&mut third).is_some());
        let alone = test.hubs.topics.stats().members_alone;
        assert_eq!(alone, 0, "{other_stays}");
    }
}

/// A subscription that is refused has made no room for itself.
#[test]
fn who_is_refused_has_no_events_forgotten() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(20).replay();
    let test = Test::with(options, |schema| schema);
    let mut all = Vec::from_iter((0..16).map(|id| test.stream_of(1, id)));
    for id in 100..104 {
        test.send_long(id, id, 1);
    }
    let is_kept = |id| {
        let mut stream = test.hubs.topics.subscribe(&id);
        matches!(stream.next().now_or_never(), Some(Some(Ok(_))))
    };
    for id in 200..210 {
        assert!(is_refused_stream(&mut test.stream_of(1, id)));
    }
    assert_eq!([100, 101, 102, 103].map(is_kept), [true; 4]);
    // Who is not refused has the oldest one forgotten, also if it does not say who it is.
    let mut second = test.stream_of(2, 200);
    let mut third = test.hubs.topics.subscribe(&201);
    assert!(third.next().now_or_never().is_none());
    assert!(second.next().now_or_never().is_none());
    assert_eq!([102, 103].map(is_kept), [true; 2]);
    // To look for the others makes room too, which only those without subscribers are for.
    assert_eq!([100, 101].map(is_kept), [false; 2]);
    assert!(
        all.iter_mut()
            .all(|one| one.next().now_or_never().is_none())
    );
}

/// Nor has another one that has yet to say who it is, or one that stays more than one.
#[test]
fn who_is_refused_beside_others_has_no_events_forgotten() {
    // A client is in 16 of them.
    let options = SharedOptions::new(8, Lag::Skip).max_topics(40).replay();
    let test = Test::with(options, |schema| schema);
    let stream = |id| test.hubs.topics.subscribe(&id);
    let own = Vec::from_iter((0..16).map(|id| test.stream_of(1, id)));
    for id in 100..124 {
        test.send_long(id, id, 1);
    }
    let unknown = Vec::from_iter((1_000..1_024).map(stream));
    for one in unknown {
        assert!(is_refused_stream(&mut one.for_client(User(1))));
    }
    let mut unknown = Vec::from_iter((1_000..1_024).map(stream));
    unknown.truncate(2);
    let _stays = unknown.pop().map(|one| one.for_client(User(2)));
    drop(unknown);
    // To subscribe makes no room yet, so this only looks.
    let mut kept = Vec::from_iter((100..124).map(stream));
    let next = kept.iter_mut().map(|one| one.next().now_or_never());
    assert_eq!(
        next.filter(|it| matches!(it, Some(Some(Ok(_))))).count(),
        23
    );
    drop(own);
}

/// If those that are to go have subscribers again, there is no room for others.
#[test]
fn there_are_not_too_many_topics_for_long() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(100).replay();
    let test = Test::with(options, |schema| schema);
    for id in 0..100 {
        test.send_long(id, id, 1);
    }
    let subscribe = |id| test.hubs.topics.subscribe(&id);
    let mut new = Vec::from_iter((1_000..1_064).map(subscribe));
    let mut old = Vec::from_iter((0..100).map(subscribe));
    assert!(new.iter_mut().all(is_refused_stream));
    let is_given =
        |one: &mut SharedStream<Job>| matches!(one.next().now_or_never(), Some(Some(Ok(_))));
    assert!(old.iter_mut().all(is_given));
    assert_eq!(test.hubs.topics.stats().topics, 100);
    // A field is refused at once, and not with its first event.
    let query = "subscription { topic(id: 2000) { number } }";
    let mut refused = test.schema.execute_stream(query).boxed();
    let code = poll(&mut refused).unwrap().errors[0].code.clone();
    assert_eq!(code, Some(ErrorCode::TooManySubscriptionTopics));
    assert!(is_over(&mut refused));
}

/// Nor one after it whose group is gone, as long as the event is kept.
#[test]
fn who_comes_later_does_not_call_a_resolver_that_panicked() {
    for delivery in [Delivery::Every, Delivery::latest_by_key(4, |_: &Job| 1)] {
        let options = SharedOptions::new(8, Lag::Skip).delivery(delivery);
        let test = Test::with(options.replay(), |schema| schema);
        let failed = |fields: &str| {
            let query = format!("subscription {{ topic(id: 1) {{ {fields} }} }}");
            let mut responses = test.schema.execute_stream(query).boxed();
            let response = poll(&mut responses).unwrap();
            response.errors.first().and_then(|err| err.code.clone())
        };
        let mut first = test.subscribe_as(1, 1, "panics");
        test.send_long(1, 13, 1);
        assert_eq!(poll(&mut first).unwrap().errors.len(), 1);
        for _ in 0..3 {
            assert_eq!(failed("panics"), Some(ErrorCode::SharedEventFailed));
        }
        drop(first);
        assert_eq!(test.hubs.topics.stats().topics, 0);
        for _ in 0..3 {
            assert_eq!(failed("panics"), Some(ErrorCode::SharedEventFailed));
        }
        assert_eq!(test.seen.take_calls(), [13]);
        // Another group has not called it, and the next event is resolved.
        assert_eq!(failed("number"), None);
        assert_eq!(failed("a: panics"), Some(ErrorCode::SharedEventFailed));
        assert_eq!(test.seen.take_calls(), [13, 13]);
        let query = "subscription { topic(id: 1) { panics } }";
        let mut last = test.schema.execute_stream(query).boxed();
        assert_eq!(poll(&mut last).unwrap().errors.len(), 1);
        test.send_long(1, 14, 1);
        assert_eq!(poll(&mut last).unwrap().errors, []);
        drop(last);
        assert_eq!(test.seen.take_calls(), [14]);
        // Only so many groups without members are remembered, and the oldest one is not.
        test.send_long(1, 13, 1);
        for at in 0..65 {
            assert!(failed(&format!("n{at}: panics")).is_some());
        }
        assert_eq!(test.seen.take_calls().len(), 65);
        assert!(failed("n1: panics").is_some());
        assert_eq!(test.seen.take_calls(), [0; 0]);
        assert!(failed("n0: panics").is_some());
        assert_eq!(test.seen.take_calls(), [13]);
    }
}

/// Nor one that is in the group only once there is room for its client.
#[test]
fn who_is_in_the_group_later_does_not_call_a_resolver_that_panicked() {
    for group_stays in [true, false] {
        // A client is in one of the groups.
        let options = SharedOptions::new(8, Lag::Skip).max_groups(8);
        let test = Test::with(options, |schema| schema);
        let own = test.subscribe_as(1, 1, "number");
        let mut fast = test.subscribe_as(2, 1, "panics");
        let mut alone = test.subscribe_as(1, 1, "panics");
        assert_eq!(test.hubs.topics.stats().members_alone, 1);
        test.send_long(1, 13, 1);
        assert_eq!(poll(&mut fast).unwrap().errors.len(), 1);
        drop(own);
        if !group_stays {
            drop(fast);
        }
        assert_eq!(poll(&mut alone).unwrap().errors.len(), 1);
        assert_eq!(test.hubs.topics.stats().members_alone, 0);
        assert_eq!(test.seen.take_calls(), [13]);
    }
}

/// A resolver that nobody waits for any more has not panicked.
#[test]
fn who_comes_later_calls_a_resolver_that_was_dropped() {
    let options = SharedOptions::new(8, Lag::Skip).replay();
    let test = Test::with(options, |schema| schema);
    let mut first = test.subscribe_as(1, 1, "later");
    test.send_long(1, 7, 1);
    assert!(poll(&mut first).is_none());
    assert_eq!(test.seen.waiting(), 1);
    drop(first);
    while Tasks::run() {}
    assert_eq!(test.seen.waiting(), 0);
    test.gate.add_permits(1);
    let request = Request::new("subscription { topic(id: 1) { later } }");
    let mut second = test.schema.execute_stream(request).boxed();
    assert_eq!(poll(&mut second).unwrap().errors, []);
    assert_eq!(test.seen.take_calls(), [7, 7]);
}

/// Eight clients can take all groups of a topic, which is what `max_groups` says. One person with
/// as many connections can not if the application says who it is.
#[test]
fn eight_clients_can_take_all_groups() {
    for (users, groups, alone, calls) in [(8_u32, 64, 50, 50), (1, 9, 56, 1)] {
        let test = Test::with(SharedOptions::new(8, Lag::Skip), |schema| schema);
        let small = |at: u32| test.subscribe_as(at % users, 1, &format!("n{at}: number"));
        let small = Vec::from_iter((0..64).map(small));
        let subscribe = |user| test.subscribe_as(user, 1, "text");
        let mut all = Vec::from_iter((100..150).map(subscribe));
        let stats = test.hubs.topics.stats();
        assert_eq!((stats.groups, stats.members_alone), (groups, alone));
        test.send_long(1, 7, 10);
        for one in &mut all {
            assert_eq!(poll(one).unwrap().errors, []);
        }
        assert_eq!(test.seen.take_calls().len(), calls);
        drop(small);
    }
}

/// The same for the topics, of which a client can take a 32nd.
#[test]
fn some_clients_can_take_all_topics() {
    for (users, topics, is_refused) in [(32, 640, true), (1, 20, false)] {
        let options = SharedOptions::new(8, Lag::Skip).max_topics(640);
        let test = Test::with(options, |schema| schema);
        let all = (0..640).map(|id| test.stream_of(id as u32 % users, id));
        let all = Vec::from_iter(all);
        assert_eq!(test.hubs.topics.stats().topics, topics);
        let mut other = test.stream_of(100, 1_000);
        assert_eq!(is_refused_stream(&mut other), is_refused);
        drop(all);
    }
}

/// Each subscription that remembers answers has a part of the room, also if they are of one
/// client. Others lose no event for that.
#[test]
fn one_client_can_have_many_parts_of_the_room() {
    let options = SharedOptions::new(8, Lag::Skip).distinct();
    let options = options.max_bytes(8_000).max_total_bytes(8_000);
    let test = Test::with(options, |schema| schema);
    let mut fast = test.subscribe_as(1, 1, "text");
    let mut slow = test.subscribe_as(1, 1, "text");
    for number in 1..=4 {
        test.send_long(1, number, 700 + number as usize);
        assert!(poll(&mut fast).is_some());
    }
    assert_eq!(test.hubs.topics.stats().answers_refused, 0);
    let one = |at| test.subscribe_as(2, 2, &format!("n{at}: text"));
    let mut many = Vec::from_iter((0..16).map(one));
    test.send_long(2, 100, 650);
    for one in &mut many {
        assert!(poll(one).is_some());
    }
    let stats = test.hubs.topics.stats();
    assert!(stats.answer_bytes <= 8_000 && stats.answers_refused > 0);
    test.seen.take_calls();
    for number in 1..=4 {
        let text = "x".repeat(700 + number);
        assert_eq!(data(&mut slow), value!({"topic": {"text": text}}));
    }
    assert!(!test.seen.take_calls().is_empty());
}

#[test]
fn a_connection_makes_few_of_the_topics() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(100);
    let test = Test::with(options, |schema| schema);
    let query = |id| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    let mut sockets = connect(&test, &[(0..20).map(query).collect()]);
    // 16 are there. The subscriptions to the other four end with the error.
    let refused = sent(&mut sockets[0]);
    let refused = refused
        .iter()
        .filter(|text| text.contains("TOO_MANY_SUBSCRIPTION_TOPICS"));
    assert_eq!(refused.count(), 4);
    assert_eq!(test.hubs.topics.stats().topics, 16);
    // Others have room.
    let mut others = connect(&test, &[(16..20).map(query).collect()]);
    assert_eq!(sent(&mut others[0]), [""; 0]);
    assert_eq!(test.hubs.topics.stats().topics, 20);
    // What it made is gone with it.
    drop(sockets);
    let mut again = connect(&test, &[(0..16).map(query).collect()]);
    assert_eq!(sent(&mut again[0]), [""; 0]);
    assert_eq!(test.hubs.topics.stats().topics, 20);
}

/// Nor does it push out the events that are kept for others, however often it tries.
#[test]
fn a_connection_pushes_out_few_of_the_topics() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(40).replay();
    let test = Test::with(options, |schema| schema);
    for id in 0..40 {
        test.hubs.topics.send(&id, test.job(id)).unwrap();
    }
    let query = |id| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    let mut sockets = connect(&test, &[(100..200).map(query).collect()]);
    let refused = sent(&mut sockets[0]);
    assert_eq!(refused.len(), 84);
    assert_eq!(test.hubs.topics.stats().topics, 16);
    drop(sockets);
    // None had to go for those that were refused. The oldest are gone.
    let is_kept = |id: &i32| {
        let mut responses = test.schema.execute_stream(query(*id)).boxed();
        poll(&mut responses).is_some()
    };
    let kept: Vec<_> = (0..40).filter(is_kept).collect();
    assert_eq!(kept, (16..40).collect::<Vec<_>>());
}

/// Before the next event, and with no event lost or twice.
#[test]
fn who_found_no_room_joins_later() {
    let options = SharedOptions::new(8, Lag::Skip).max_groups(1);
    let test = Test::with(options, |schema| schema);
    let query = |name: &str| format!("subscription {{ job {{ {name}: number }} }}");
    let first = test.subscribe(query("a"));
    let mut all = ["b", "b"].map(|name| test.subscribe(query(name)));
    let answer = |number: i32| from_json(serde_json::json!({ "job": { "b": number } }));
    test.send(1);
    for responses in &mut all {
        assert_eq!(data(responses), answer(1));
    }
    assert_eq!(test.seen.take_calls(), [1, 1]);
    // Two events wait when the group goes that was in the way.
    test.send(2);
    test.send(3);
    drop(first);
    test.send(4);
    for event in 2..=4 {
        for responses in &mut all {
            assert_eq!(data(responses), answer(event));
        }
    }
    assert!(all.iter_mut().all(|responses| poll(responses).is_none()));
    // The one has the answer to the first of these before the other joins.
    assert_eq!(test.seen.take_calls(), [2, 2, 3, 4]);
    let stats = test.hubs.jobs.stats();
    assert_eq!(
        (stats.groups, stats.members, stats.members_alone),
        (1, 2, 0)
    );
}

#[test]
fn there_are_so_many_topics() {
    let options = SharedOptions::new(8, Lag::Skip).max_topics(2);
    let test = Test::with(options, |schema| schema);
    let topic = |id: i32| format!("subscription {{ topic(id: {id}) {{ number }} }}");
    // Nobody sends anything to the second one.
    let mut all = [1, 2, 1].map(|id| test.subscribe(topic(id)));
    let mut refused = test.schema.execute_stream(topic(3)).boxed();
    let response = poll(&mut refused).unwrap();
    assert_eq!(
        response.errors[0].code,
        Some(ErrorCode::TooManySubscriptionTopics)
    );
    assert!(is_over(&mut refused));
    let mut stream = test.hubs.topics.subscribe(&3);
    let failed = stream.next().now_or_never().unwrap().unwrap();
    assert!(failed.is_err());
    assert!(stream.next().now_or_never().unwrap().is_none());

    test.hubs.topics.send(&1, test.job(1)).unwrap();
    test.hubs.topics.send(&3, test.job(3)).unwrap();
    assert_eq!(data(&mut all[0]), number("topic", 1));
    assert!(poll(&mut all[1]).is_none());
    assert_eq!(data(&mut all[2]), number("topic", 1));
    assert_eq!(test.seen.take_calls(), [1]);

    // A topic is gone with its last subscriber.
    let [first, second, third] = all;
    drop(first);
    assert!(is_refused(&test, &topic(3)));
    drop(second);
    let mut other = test.subscribe(topic(3));
    assert!(is_refused(&test, &topic(4)));
    test.hubs.topics.send(&3, test.job(4)).unwrap();
    assert_eq!(data(&mut other), number("topic", 4));
    drop((third, other));
    drop(test.subscribe(topic(5)));
}

fn is_refused(test: &Test, query: &str) -> bool {
    let mut responses = test.schema.execute_stream(query).boxed();
    poll(&mut responses).is_some_and(|response| response.is_err())
}

/// Each member is held to the limits as if it had resolved the event, and no event counts for
/// the next one.
#[test]
fn the_limits_are_those_of_each_member() {
    let options = || SharedOptions::new(8, Lag::Skip);
    let bytes = Test::with(options(), |schema| schema.limit_response_bytes(200));
    let errors = Test::with(options(), |schema| schema.limit_execution_errors(3));
    for (test, query, small, large, code) in [
        (
            &bytes,
            "subscription { job { text } }",
            100,
            1_000,
            ErrorCode::ResponseTooLarge,
        ),
        (
            &errors,
            "subscription { job { failures { of } } }",
            3,
            4,
            ErrorCode::TooManyExecutionErrors,
        ),
    ] {
        let mut all = test.subscribe_all(3, query);
        for event in [small, large, small] {
            test.send(event);
            for responses in &mut all {
                let response = poll(responses).unwrap();
                let refused = response.errors.iter().any(|err| err.code == Some(code));
                assert_eq!(refused, event == large, "{event}: {:?}", response.errors);
            }
        }
        assert_eq!(test.seen.take_calls(), [small, large, small]);
    }
}

#[test]
fn the_errors_have_the_same_paths_for_all() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, "subscription { a: job { b: failures { c: of } } }");
    test.send(2);
    for responses in &mut all {
        let response = poll(responses).unwrap();
        let expected = value!({ "a": { "b": [null, null] } });
        assert_eq!(read(&response), expected);
        let errors: Vec<_> = response.errors.iter().collect();
        assert_eq!(errors.len(), 2);
        for (at, err) in errors.into_iter().enumerate() {
            assert_eq!(err.message, "no");
            assert_eq!(
                err.locations(),
                [Pos {
                    line: 1,
                    column: 39
                }]
            );
            let path = [
                PathSegment::Field("a".into()),
                PathSegment::Field("b".into()),
                PathSegment::Index(at),
                PathSegment::Field("c".into()),
            ];
            assert_eq!(err.path(), path);
        }
    }
    assert_eq!(test.seen.take_calls(), [2]);
}

/// The error of an event that was not resolved for a group.
fn assert_failed(responses: &mut Responses) {
    let response = poll(responses).expect("there is a response");
    assert_eq!(read(&response), Value::Null);
    let [err] = &response.errors[..] else {
        panic!("{:?}", response.errors)
    };
    assert_eq!(err.code, Some(ErrorCode::SharedEventFailed));
    assert_eq!(err.message, "The event could not be resolved.");
    assert_eq!(err.path(), [PathSegment::Field("job".into())]);
}

/// What a resolver did before it panicked is done once.
#[test]
fn a_panic_ends_an_event_for_all() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, "subscription { job { panics } }");
    test.send(13);
    test.send(1);
    all.iter_mut().for_each(assert_failed);
    assert_eq!(test.seen.take_calls(), [13]);
    for responses in &mut all {
        assert_eq!(data(responses), value!({ "job": { "panics": 1 } }));
    }
    assert_eq!(test.seen.take_calls(), [1]);
}

/// Without a group it is a panic of the subscriber, as with any other subscription.
#[test]
fn a_panic_outside_of_a_group_is_that_of_the_subscriber() {
    let options = SharedOptions::new(8, Lag::Skip).max_groups(0);
    let test = Test::with(options, |schema| schema);
    let mut responses = test.subscribe("subscription { job { panics } }");
    test.send(13);
    let polled = std::panic::AssertUnwindSafe(|| poll(&mut responses));
    assert!(std::panic::catch_unwind(polled).is_err());
}

#[test]
fn a_task_that_is_dropped_ends_an_event_for_all() {
    let test = Test::new();
    let mut all = test.subscribe_all(3, LATER);
    test.send(1);
    assert!(all.iter_mut().all(|one| poll(one).is_none()));
    assert_eq!(test.seen.waiting(), 1);
    Tasks::drop_all();
    assert_eq!(test.seen.waiting(), 0);
    all.iter_mut().for_each(assert_failed);
    test.send(2);
    test.gate.add_permits(1);
    for responses in &mut all {
        assert_eq!(data(responses), value!({ "job": { "later": 2 } }));
    }
    assert_eq!(test.seen.take_calls(), [1, 2]);
}

/// Refuses every second task.
#[derive(Default)]
struct Refuses(AtomicUsize);

impl Spawn for Refuses {
    fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        match self.0.fetch_add(1, Ordering::SeqCst) % 2 {
            0 => Err(SpawnError::shutdown()),
            _ => Tasks.spawn_obj(future),
        }
    }
}

#[test]
fn a_task_that_is_refused_ends_an_event_for_all() {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with_spawner(Refuses::default(), options, |schema| schema);
    let mut all = test.subscribe_all(3, NUMBER);
    test.send(1);
    test.send(2);
    all.iter_mut().for_each(assert_failed);
    for responses in &mut all {
        assert_eq!(data(responses), number("job", 2));
    }
    assert_eq!(test.seen.take_calls(), [2]);
}

/// Whoever comes first, the resolvers of a group see the task of the hub, and those of a
/// subscriber on its own see its task.
#[test]
fn no_task_local_of_a_subscriber_is_shared() {
    for (groups, expected) in [(1, ["nobody", "nobody"]), (0, ["one", "two"])] {
        let options = SharedOptions::new(8, Lag::Skip).max_groups(groups);
        let test = Test::with(options, |schema| schema);
        let query = "subscription { job { ofTask } }";
        let mut all =
            ["one", "two"].map(|name| (name, OF_TASK.sync_scope(name, || test.subscribe(query))));
        test.send(1);
        // Both of them ask before the task runs.
        let ask = |responses: &mut Responses| responses.next().now_or_never().flatten();
        let mut found = all
            .each_mut()
            .map(|(name, responses)| OF_TASK.sync_scope(*name, || ask(responses)));
        Tasks::run();
        for ((name, responses), found) in all.iter_mut().zip(&mut found) {
            if found.is_none() {
                *found = OF_TASK.sync_scope(*name, || ask(responses));
            }
        }
        for (response, name) in found.iter().zip(expected) {
            let response = response.as_ref().expect("there is a response");
            assert_eq!(read(response), value!({ "job": { "ofTask": name } }));
        }
    }
}

/// Counts the hooks of a request, which add to its response.
#[derive(Clone)]
struct Hooks {
    sharing: EventSharing,
    executes: Arc<AtomicUsize>,
    resolves: Arc<AtomicUsize>,
    uses: Arc<AtomicUsize>,
}

impl ExtensionFactory for Hooks {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }

    fn event_sharing(&self) -> EventSharing {
        self.sharing
    }
}

impl Extension for Hooks {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        let number = self.executes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let response = next.run(ctx, operation_name).await;
            response.extension("number", Value::from(number))
        })
    }

    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        Box::pin(next.run(ctx, info))
    }

    fn wants_limits_used(&self, _: &ExtensionContext<'_>) -> bool {
        true
    }

    fn limits_used(&self, _: &ExtensionContext<'_>, _: &LimitUsage<'_>) {
        self.uses.fetch_add(1, Ordering::SeqCst);
    }
}

/// The fields that `resolve` is called for are `job` and its `number`.
#[test]
fn an_extension_has_the_response_of_each_member() {
    for (sharing, calls, resolves) in [
        (EventSharing::Never, vec![1, 1, 1], 6),
        (EventSharing::WithoutResolve, vec![1], 0),
        (EventSharing::ResolveOnce, vec![1], 2),
    ] {
        let hooks = Hooks {
            sharing,
            executes: Arc::default(),
            resolves: Arc::default(),
            uses: Arc::default(),
        };
        let options = SharedOptions::new(8, Lag::Skip);
        let test = Test::with(options, |schema| schema.extension(hooks.clone()));
        let mut all = test.subscribe_all(3, NUMBER);
        test.send(1);
        for (at, responses) in all.iter_mut().enumerate() {
            let response = poll(responses).unwrap();
            assert_eq!(read(&response), number("job", 1));
            assert_eq!(response.extensions["number"], Value::from(at));
        }
        assert_eq!(test.seen.take_calls(), calls);
        assert_eq!(hooks.resolves.load(Ordering::SeqCst), resolves);
        assert_eq!(hooks.uses.load(Ordering::SeqCst), 3);
    }
}

/// Hides a number from everyone.
struct Masks(EventSharing);

struct Mask;

impl ExtensionFactory for Masks {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Mask)
    }

    fn event_sharing(&self) -> EventSharing {
        self.0
    }
}

impl Extension for Mask {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let is_masked = info.name == "number";
            let value = next.run(ctx, info).await?;
            Ok(if is_masked {
                Some(Value::from(-1))
            } else {
                value
            })
        })
    }
}

/// Two subscribers of a group, one that finds no room for its group, and one of a field that is
/// not shared.
#[test]
fn a_value_that_an_extension_changes_is_the_same_for_all() {
    let queries = [
        ("job", NUMBER),
        ("job", NUMBER),
        ("job", "subscription { job { number  } }"),
        ("unshared", "subscription { unshared { number } }"),
    ];
    for (sharing, calls) in [
        (EventSharing::Never, vec![1; 4]),
        (EventSharing::ResolveOnce, vec![1; 3]),
    ] {
        let options = SharedOptions::new(8, Lag::Skip).max_groups(1);
        let test = Test::with(options, |schema| schema.extension(Masks(sharing)));
        let mut all = queries.map(|(_, query)| test.subscribe(query));
        test.send(1);
        for (responses, (field, _)) in all.iter_mut().zip(queries) {
            assert_eq!(data(responses), number(field, -1));
        }
        assert_eq!(test.seen.take_calls(), calls);
    }
}

/// An extension of an application, which knows nothing of this.
struct Silent;

impl ExtensionFactory for Silent {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Mask)
    }
}

/// Another one, which is there for no request.
struct Off;

impl ExtensionFactory for Off {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Mask)
    }

    fn is_enabled(&self) -> bool {
        false
    }
}

#[test]
fn an_extension_that_says_nothing_stops_the_sharing() {
    let check = |set: fn(Builder) -> Builder| {
        let test = Test::with(SharedOptions::new(8, Lag::Skip), set);
        test.check(NUMBER)
    };
    let named = |check: Result<(), NotShared>, end: &str| match check {
        Err(NotShared::Extension { name, .. }) => assert!(name.ends_with(end), "{name}"),
        other => panic!("{other:?}"),
    };
    named(check(|schema| schema.extension(Silent)), "::Silent");
    named(check(|schema| schema.extension(Off)), "::Off");
    let with_another = |schema: Builder| schema.extension(Analyzer).extension(Silent);
    named(check(with_another), "::Silent");
    let all_say_so = |schema: Builder| {
        let schema = schema.extension(Analyzer).extension(LimitReport::always());
        schema.extension(Masks(EventSharing::ResolveOnce))
    };
    assert_eq!(check(all_say_so), Ok(()));
    #[cfg(feature = "log")]
    assert_eq!(check(|schema| schema.extension(extensions::Logger)), Ok(()));
    #[cfg(feature = "tracing")]
    assert_eq!(
        check(|schema| schema.extension(extensions::Tracing)),
        Ok(())
    );
    #[cfg(feature = "apollo_tracing")]
    named(
        check(|schema| schema.extension(extensions::ApolloTracing)),
        "::ApolloTracing",
    );
}

/// Each has the analysis in its first response only, and the limits in all of them.
#[test]
fn the_reports_of_extensions_are_those_of_each_member() {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with(options, |schema| {
        schema.extension(Analyzer).extension(LimitReport::always())
    });
    let mut all = test.subscribe_all(2, NUMBER);
    for event in 1..=2 {
        test.send(event);
        for responses in &mut all {
            let response = poll(responses).unwrap();
            assert_eq!(read(&response), number("job", event));
            let analyzer = response.extensions.get("analyzer");
            let expected = value!({ "complexity": 2, "depth": 2 });
            assert_eq!(analyzer, (event == 1).then_some(&expected));
            assert!(response.extensions.contains_key("limits"));
        }
    }
    assert_eq!(test.seen.take_calls(), [1, 2]);
}

/// With an error, with a null that goes up to a field or to the root, and with extensions.
#[test]
fn a_shared_answer_is_byte_for_byte_that_of_one_subscriber() {
    let failed = |at| {
        format!(
            r#"{{"message":"no","locations":[{{"line":2,"column":19}}],"path":["job","failures",{at},"of"]}}"#
        )
    };
    let no_data = std::any::type_name::<Tenant>();
    // How many resolvers note the event, what is asked for and what is sent.
    let cases = [
        (
            2,
            "{ text failures { of } } }",
            format!(
                r#"{{"errors":[{},{}],"data":{{"job":{{"text":"xx","failures":[null,null]}}}},"extensions":{{"analyzer":{{"complexity":4,"depth":3}}}}}}"#,
                failed(0),
                failed(1)
            ),
        ),
        (
            1,
            "{ text tenant } }",
            format!(
                r#"{{"errors":[{{"message":"Data `{no_data}` does not exist.","locations":[{{"line":2,"column":8}}],"path":["job","tenant"],"extensions":{{"code":"INTERNAL_SERVER_ERROR"}}}}],"data":null,"extensions":{{"analyzer":{{"complexity":3,"depth":2}}}}}}"#
            ),
        ),
    ];
    for (calls, selection, expected) in cases {
        let options = SharedOptions::new(8, Lag::Skip);
        let test = Test::with(options, |schema| schema.extension(Analyzer));
        let query = |field| format!("subscription {{ job: {field}\n{selection}");
        let queries = [query("job"), query("job"), query("unshared")];
        let mut all = queries.each_ref().map(|query| test.subscribe(query));
        let mut sockets = connect(&test, &queries.clone().map(|query| vec![query]));
        for socket in &mut sockets {
            assert_eq!(sent(socket), [""; 0]);
        }
        test.send(2);
        for responses in &mut all {
            let text = poll(responses).unwrap().into_json_text();
            assert_eq!(String::from_utf8(text).unwrap(), expected);
        }
        let frames: Vec<_> = sockets.iter_mut().flat_map(sent).collect();
        assert_eq!(frames.len(), 3);
        for frame in &frames {
            assert_eq!(frame, &frames[2]);
            assert!(frame.contains(&expected), "{frame}");
        }
        // Four that share it, and two that do not.
        assert_eq!(test.seen.take_calls(), vec![2; 3 * calls]);
    }
}

/// It is resolved once anyway, and in the order of the hub.
#[test]
fn events_at_once_change_nothing_for_a_shared_field() {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with(options, |schema| schema.subscription_events_at_once(4));
    let mut all = test.subscribe_all(2, LATER);
    (1..=3).for_each(|event| test.send(event));
    assert!(all.iter_mut().all(|one| poll(one).is_none()));
    assert_eq!(test.seen.waiting(), 1);
    test.gate.add_permits(3);
    for responses in &mut all {
        for event in 1..=3 {
            assert_eq!(data(responses), value!({ "job": { "later": event } }));
        }
    }
    assert_eq!(test.seen.take_calls(), [1, 2, 3]);
}

/// How many resolvers wait for one connection with so many subscriptions, all of different
/// groups, when an event has 100 fields that wait. All of them may have 4 that wait.
fn waiting_of_a_connection(field: &str, subscriptions: usize) -> usize {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with(options, |schema| schema.limit_waiting(4));
    let query = |id| format!("subscription {{ a{id}: {field} {{ waiters {{ later }} }} }}");
    let mut sockets = connect(&test, &[(0..subscriptions).map(query).collect()]);
    let socket = &mut sockets[0];
    assert!(socket.next().now_or_never().is_none());
    test.send(100);
    assert!(socket.next().now_or_never().is_none());
    Tasks::run();
    assert!(socket.next().now_or_never().is_none());
    let waiting = test.seen.waiting();
    drop(sockets);
    Tasks::run();
    assert_eq!(test.seen.waiting(), 0);
    waiting
}

/// A connection does not have more at once for each group that it makes, but the limit for one
/// request once more.
#[test]
fn a_connection_resolves_one_shared_event_at_a_time() {
    for (subscriptions, unshared) in [(1, 4), (4, 7), (10, 13)] {
        let waiting = waiting_of_a_connection("unshared", subscriptions);
        assert_eq!(waiting, unshared, "{subscriptions}");
    }
    for (subscriptions, shared) in [(1, 4), (4, 10), (10, 16)] {
        let waiting = waiting_of_a_connection("job", subscriptions);
        assert_eq!(waiting, shared, "{subscriptions}");
    }
}

/// The one of the library needs the feature `tokio`.
struct OnTokio;

impl Spawn for OnTokio {
    fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        tokio::spawn(future);
        Ok(())
    }
}

#[tokio::test]
async fn over_websockets() {
    let options = SharedOptions::new(8, Lag::Skip);
    let test = Test::with_spawner(OnTokio, options, |schema| schema);
    let mut sockets = Vec::new();
    for id in ["1", "2", "3"] {
        let (sender, receiver) = futures_channel::mpsc::unbounded();
        let send = |message: serde_json::Value| sender.unbounded_send(message.to_string());
        send(serde_json::json!({ "type": "connection_init" })).unwrap();
        let payload = serde_json::json!({ "query": NUMBER });
        send(serde_json::json!({ "type": "subscribe", "id": id, "payload": payload })).unwrap();
        let schema = test.schema.clone();
        let mut socket = Socket::new(schema, receiver, WebSocketProtocols::GraphqlTransportWs);
        let ack = socket.next().await.unwrap().into_text().unwrap();
        assert_eq!(ack, r#"{"type":"connection_ack"}"#);
        assert!(socket.next().now_or_never().is_none());
        sockets.push((id, sender, socket));
    }
    for event in 1..=2 {
        test.send(event);
        for (id, _, socket) in &mut sockets {
            let text = socket.next().await.unwrap().into_text().unwrap();
            assert_eq!(
                text,
                format!(
                    r#"{{"type":"next","id":"{id}","payload":{{"data":{{"job":{{"number":{event}}}}}}}}}"#
                )
            );
        }
        assert_eq!(test.seen.take_calls(), [event]);
    }
}

/// Lets no time pass, and has nothing to spawn.
struct Still;

impl Spawn for Still {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

impl Timer for Still {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn over_multipart_responses() {
    let test = Test::new();
    let runtime = Runtime::new(Still, Still);
    let mut answers = Vec::new();
    for _ in 0..3 {
        let headers = [
            ("content-type", "application/json"),
            (
                "accept",
                r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
            ),
        ];
        let head = RequestHead::new("POST", "", headers);
        let body = serde_json::json!({ "query": NUMBER }).to_string();
        let body = || stream::iter([Ok(body.into())]).boxed();
        let request = IncomingRequest::new(&head, RequestOptions::default(), &runtime, body);
        let exchange = request.unwrap().exchange().await.unwrap();
        let response = exchange.execute(test.schema.clone()).await;
        let ResponseBody::Stream(parts) = response.into_body() else {
            panic!("it has parts")
        };
        let mut parts = parts.boxed();
        while parts.next().now_or_never().is_some() {}
        answers.push(parts);
    }
    test.send(1);
    for parts in &mut answers {
        assert!(parts.next().now_or_never().is_none());
    }
    Tasks::run();
    for parts in &mut answers {
        let mut text = Vec::new();
        while let Some(part) = parts.next().now_or_never() {
            text.extend_from_slice(part.unwrap().as_ref());
        }
        let text = String::from_utf8(text).unwrap();
        let expected = r#"{"payload":{"data":{"job":{"number":1}}}}"#;
        assert_eq!(text.matches(expected).count(), 1, "{text}");
    }
    assert_eq!(test.seen.take_calls(), [1]);
}

#[cfg(feature = "tokio")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_the_tasks_of_tokio() {
    let options = SharedOptions::new(8, Lag::Skip);
    let spawner = graphql_turbo::runtime::TokioSpawner::current();
    let test = Test::with_spawner(spawner, options, |schema| schema);
    let mut all = test.subscribe_all(20, LATER);
    let events: Vec<_> = (1..=3).collect();
    events.iter().for_each(|event| test.send(*event));
    test.gate.add_permits(3);
    let readers = all.iter_mut().map(|one| one.take(3).collect::<Vec<_>>());
    for responses in futures_util::future::join_all(readers).await {
        for (event, response) in events.iter().zip(&responses) {
            assert_eq!(read(response), value!({ "job": { "later": (*event) } }));
        }
    }
    assert_eq!(test.seen.take_calls(), [1, 2, 3]);
}
