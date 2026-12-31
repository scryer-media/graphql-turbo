// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A guard on an input is asked for each subscriber, however the input is reached, so a field
//! that takes one is not shared. That of the subscription field itself is asked where each
//! subscribes, and the events are shared by those that it lets in.

#![cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]

use std::sync::{Arc, Mutex};

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::BoxStream};
use graphql_turbo::{shared_subscriptions::*, *};

#[path = "support/tasks.rs"]
#[allow(dead_code)]
mod tasks;

use tasks::{NoTimer, Tasks};

/// What the guards and the resolvers write down. It is data of the schema, so that a guard
/// that is asked for nobody in particular is there too.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, what: String) {
        self.0.lock().unwrap().push(what);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

struct Viewer(&'static str);

/// Agrees for `a` and `b`.
fn ask(ctx: &Context<'_>) -> Result<()> {
    let name = ctx.data_opt::<Viewer>().map_or("nobody", |viewer| viewer.0);
    ctx.data::<Log>()?.add(format!("ask {name}"));
    match name {
        "a" | "b" => Ok(()),
        _ => Err(format!("not for {name}").into()),
    }
}

fn resolved(ctx: &Context<'_>) -> Option<i32> {
    ctx.data_unchecked::<Log>().add("resolve".into());
    Some(1)
}

#[derive(InputObject)]
struct Deep {
    #[graphql(guard = ask)]
    secret: Option<bool>,
}

#[derive(InputObject)]
struct Middle {
    deep: Option<Deep>,
}

#[derive(InputObject)]
struct Outer {
    name: Option<String>,
    middle: Option<Middle>,
}

#[derive(OneofObject)]
enum By {
    #[graphql(guard = ask)]
    Id(i32),
    Name(String),
}

#[derive(InputObject)]
struct Page {
    size: Option<i32>,
    #[graphql(guard = ask)]
    after: Option<i32>,
}

/// Its fields have no guard themselves.
#[derive(InputObject)]
struct Search {
    text: Option<String>,
    outer: Option<Outer>,
}

struct Traced;

impl CustomDirective for Traced {
    fn resolve_field<'a>(
        &'a self,
        _: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(resolve)
    }
}

#[Directive(location = "Field")]
fn traced(_outer: Outer) -> impl CustomDirective {
    Traced
}

struct Job;

#[Object]
impl Job {
    async fn plain(&self, ctx: &Context<'_>, _size: Option<i32>) -> Option<i32> {
        resolved(ctx)
    }

    async fn nested(&self, ctx: &Context<'_>, _outer: Option<Outer>) -> Option<i32> {
        resolved(ctx)
    }

    async fn listed(&self, ctx: &Context<'_>, _all: Vec<Vec<Outer>>) -> Option<i32> {
        resolved(ctx)
    }

    async fn chosen(&self, ctx: &Context<'_>, _by: By) -> Option<i32> {
        resolved(ctx)
    }

    async fn flat(&self, ctx: &Context<'_>, #[graphql(flatten)] _page: Page) -> Option<i32> {
        resolved(ctx)
    }

    async fn flat_deep(
        &self,
        ctx: &Context<'_>,
        #[graphql(flatten)] _search: Search,
    ) -> Option<i32> {
        resolved(ctx)
    }

    async fn node(&self) -> Node {
        Node::Own(Own)
    }
}

struct Own;

#[Object]
impl Own {
    async fn of(&self, ctx: &Context<'_>, _outer: Option<Outer>) -> Option<i32> {
        resolved(ctx)
    }
}

#[derive(Interface)]
#[graphql(field(
    name = "of",
    ty = "Option<i32>",
    arg(name = "outer", ty = "Option<Outer>")
))]
enum Node {
    Own(Own),
}

struct Query;

#[Object]
impl Query {
    async fn ready(&self) -> bool {
        true
    }
}

struct Subscription(SharedEvents<Job>);

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn job(&self) -> SharedStream<Job> {
        self.0.subscribe()
    }

    #[graphql(shared)]
    async fn jobs(
        &self,
        ctx: &Context<'_>,
        _outer: Option<Outer>,
        #[graphql(flatten)] _page: Page,
    ) -> SharedStream<Job> {
        ctx.data_unchecked::<Log>().add("subscribe".into());
        self.0.subscribe()
    }
}

type Responses = BoxStream<'static, Response>;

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

fn read(response: &Response) -> Value {
    serde_json::from_str(&serde_json::to_string(&response.data).unwrap()).unwrap()
}

/// Two subscribers ask for `of`, whose guard refuses the second one.
fn each_is_asked(
    query: &str,
    start: impl Fn(Request) -> Responses,
    send: impl Fn(),
    log: &Log,
    expected: impl Fn(Value) -> Value,
) {
    let mut all = ["a", "c"].map(|name| start(Request::new(query).data(Viewer(name))));
    for responses in &mut all {
        assert!(poll(responses).is_none(), "{query}");
    }
    assert_eq!(log.take(), [""; 0], "{query}");
    send();
    let [allowed, refused] = &mut all;
    let response = poll(allowed).unwrap();
    assert_eq!(response.errors, [], "{query}");
    assert_eq!(read(&response), expected(value!(1)), "{query}");
    assert_eq!(log.take(), ["ask a", "resolve"], "{query}");
    let response = poll(refused).unwrap();
    assert_eq!(response.errors.len(), 1, "{query}");
    assert_eq!(response.errors[0].message, "not for c", "{query}");
    assert_eq!(read(&response), expected(value!(null)), "{query}");
    assert_eq!(log.take(), ["ask c"], "{query}");
}

fn schema(hub: &SharedEvents<Job>, log: &Log) -> Schema<Query, EmptyMutation, Subscription> {
    Schema::build(Query, EmptyMutation, Subscription(hub.clone()))
        .directive(traced)
        .data(log.clone())
        .finish()
        .unwrap()
}

fn not_shared(field: &str) -> String {
    format!(
        "the field `{field}` is not the same for all subscribers: it can take an input with a guard"
    )
}

#[test]
fn a_field_with_a_guarded_input_is_asked_for_each_subscriber() {
    let (hub, log) = (
        SharedEvents::new(Tasks, NoTimer, SharedOptions::new(2, Lag::End)),
        Log::default(),
    );
    let schema = schema(&hub, &log);
    let deep = "{ middle: { deep: { secret: true } } }";
    let directive = "the field `Job.plain` is not the same for all subscribers: it has the \
                     directive `@traced`"
        .to_string();
    for (field, why) in [
        (format!("nested(outer: {deep})"), not_shared("Job.nested")),
        (
            format!("listed(all: [[{{}}, {deep}]])"),
            not_shared("Job.listed"),
        ),
        ("chosen(by: { id: 1 })".into(), not_shared("Job.chosen")),
        ("flat(after: 1)".into(), not_shared("Job.flat")),
        (
            format!("flatDeep(outer: {deep})"),
            not_shared("Job.flatDeep"),
        ),
        (format!("plain @traced(outer: {deep})"), directive),
    ] {
        let query = format!("subscription {{ job {{ it: {field} }} }}");
        let check = schema.check_shared_subscription(query.as_str());
        let check = check.now_or_never().unwrap();
        assert_eq!(check.unwrap_err().to_string(), why, "{field}");
        each_is_asked(
            &query,
            |request| schema.execute_stream(request).boxed(),
            || drop(hub.send(Job)),
            &log,
            |it| value!({ "job": { "it": it } }),
        );
    }

    let query = format!("subscription {{ job {{ node {{ it: of(outer: {deep}) }} }} }}");
    let check = schema.check_shared_subscription(query.as_str());
    let check = check.now_or_never().unwrap();
    assert_eq!(check.unwrap_err().to_string(), not_shared("Node.of"));
    each_is_asked(
        &query,
        |request| schema.execute_stream(request).boxed(),
        || drop(hub.send(Job)),
        &log,
        |it| value!({ "job": { "node": { "it": it } } }),
    );
}

/// The type of the input decides, and not what one request gives. An argument without a guard
/// in it changes nothing.
#[test]
fn a_field_without_a_guarded_input_is_shared() {
    let (hub, log) = (
        SharedEvents::new(Tasks, NoTimer, SharedOptions::new(2, Lag::End)),
        Log::default(),
    );
    let schema = schema(&hub, &log);
    for (field, shared) in [
        ("plain(size: 1)", true),
        ("nested", false),
        ("nested(outer: { name: \"a\" })", false),
        ("chosen(by: { name: \"a\" })", false),
        ("flat(size: 1)", false),
    ] {
        let query = format!("subscription {{ job {{ it: {field} }} }}");
        let check = schema.check_shared_subscription(query.as_str());
        assert_eq!(check.now_or_never().unwrap().is_ok(), shared, "{field}");
        let mut all = ["a", "c"].map(|name| {
            let request = Request::new(&query).data(Viewer(name));
            schema.execute_stream(request).boxed()
        });
        assert!(all.iter_mut().all(|one| poll(one).is_none()));
        hub.send(Job).unwrap();
        for responses in &mut all {
            let response = poll(responses).unwrap();
            assert_eq!(response.errors, [], "{field}");
            assert_eq!(read(&response), value!({ "job": { "it": 1 } }), "{field}");
        }
        let times = if shared { 1 } else { 2 };
        assert_eq!(log.take(), vec!["resolve"; times], "{field}");
    }
}

/// The arguments of the subscription field are read where each subscribes, and so are their
/// guards asked there. Who is refused is no subscriber, and the others share the events.
#[test]
fn a_shared_field_asks_the_guards_of_its_own_inputs_for_each_subscriber() {
    let (hub, log) = (
        SharedEvents::new(Tasks, NoTimer, SharedOptions::new(2, Lag::End)),
        Log::default(),
    );
    let schema = schema(&hub, &log);
    for arguments in ["outer: { middle: { deep: { secret: true } } }", "after: 1"] {
        let query = format!("subscription {{ jobs({arguments}) {{ plain }} }}");
        let check = schema.check_shared_subscription(query.as_str());
        assert_eq!(check.now_or_never(), Some(Ok(())));
        let start = |name| {
            let request = Request::new(&query).data(Viewer(name));
            schema.execute_stream(request).boxed()
        };
        let mut all = Vec::new();
        for name in ["a", "b"] {
            let mut responses = start(name);
            assert!(poll(&mut responses).is_none());
            assert_eq!(log.take(), [&format!("ask {name}"), "subscribe"]);
            all.push(responses);
        }
        let mut refused = start("c");
        let response = poll(&mut refused).unwrap();
        assert_eq!(response.errors.len(), 1);
        assert_eq!(response.errors[0].message, "not for c");
        assert_eq!(read(&response), value!(null));
        assert!(refused.next().now_or_never().unwrap().is_none());
        assert_eq!(log.take(), ["ask c"]);

        hub.send(Job).unwrap();
        for responses in &mut all {
            let response = poll(responses).unwrap();
            assert_eq!(response.errors, []);
            assert_eq!(read(&response), value!({ "jobs": { "plain": 1 } }));
        }
        assert_eq!(log.take(), ["resolve"]);
    }
}

#[cfg(feature = "dynamic-schema")]
mod with_a_dynamic_schema {
    use graphql_turbo::dynamic::*;

    use super::{
        FutureExt, Lag, Log, NoTimer, SharedEvents, SharedOptions, StreamExt, Tasks, Viewer, ask,
        each_is_asked, not_shared, poll, read, resolved, value,
    };

    type Hub = SharedEvents<FieldValue<'static>>;

    fn schema(hub: &Hub, log: &Log) -> Schema {
        let int = || TypeRef::named(TypeRef::INT);
        let field = |name: &str| {
            Field::new(name, int(), |ctx| {
                FieldFuture::from_value(resolved(ctx.ctx).map(Into::into))
            })
        };
        let filter = InputObject::new("Filter")
            .field(InputValue::new("name", TypeRef::named(TypeRef::STRING)))
            .field(InputValue::new("secret", int()).guard(ask));
        let filter_of = || InputValue::new("filter", TypeRef::named("Filter"));
        let job = Object::new("Job")
            .field(field("plain"))
            .field(field("argument").argument(InputValue::new("most", int()).guard(ask)))
            .field(field("filtered").argument(filter_of()))
            .field(Field::new("node", TypeRef::named_nn("Node"), |_| {
                let own = FieldValue::value(1).with_type("Own");
                FieldFuture::new(async move { Ok(Some(own)) })
            }));
        // An object may take more than its interface says.
        let node = Interface::new("Node").field(InterfaceField::new("of", int()));
        let own = Object::new("Own")
            .implement("Node")
            .field(field("of").argument(filter_of()));
        let hub = hub.clone();
        let jobs = SubscriptionField::shared("jobs", TypeRef::named_nn("Job"), move |ctx| {
            if ctx.args.iter().next().is_some() {
                ctx.data_unchecked::<Log>().add("subscribe".into());
            }
            let events = hub.subscribe();
            SharedFieldFuture::new(async move { Ok(events) })
        });
        let jobs = jobs
            .argument(InputValue::new("most", int()).guard(ask))
            .argument(filter_of());
        Schema::build("Query", None, Some("Subscription"))
            .register(filter)
            .register(job)
            .register(node)
            .register(own)
            .register(Object::new("Query").field(field("ready")))
            .register(Subscription::new("Subscription").field(jobs))
            .data(log.clone())
            .finish()
            .unwrap()
    }

    #[test]
    fn a_field_with_a_guarded_input_is_asked_for_each_subscriber() {
        let (hub, log) = (
            Hub::new(Tasks, NoTimer, SharedOptions::new(2, Lag::End)),
            Log::default(),
        );
        let schema = schema(&hub, &log);
        for (field, name) in [
            ("argument(most: 1)", "Job.argument"),
            ("filtered(filter: { secret: 1 })", "Job.filtered"),
        ] {
            let query = format!("subscription {{ jobs {{ it: {field} }} }}");
            let check = schema.check_shared_subscription(query.as_str());
            let check = check.now_or_never().unwrap();
            assert_eq!(check.unwrap_err().to_string(), not_shared(name));
            each_is_asked(
                &query,
                |request| schema.execute_stream(request).boxed(),
                || drop(hub.send(FieldValue::value(1))),
                &log,
                |it| value!({ "jobs": { "it": it } }),
            );
        }
        let check = schema.check_shared_subscription("subscription { jobs { node { of } } }");
        let check = check.now_or_never().unwrap();
        assert_eq!(check.unwrap_err().to_string(), not_shared("Node.of"));
    }

    #[test]
    fn a_shared_field_asks_the_guards_of_its_own_inputs_for_each_subscriber() {
        let (hub, log) = (
            Hub::new(Tasks, NoTimer, SharedOptions::new(2, Lag::End)),
            Log::default(),
        );
        let schema = schema(&hub, &log);
        for arguments in ["most: 1", "filter: { secret: 1 }"] {
            let query = format!("subscription {{ jobs({arguments}) {{ plain }} }}");
            let start = |name| {
                let request = graphql_turbo::Request::new(&query).data(Viewer(name));
                schema.execute_stream(request).boxed()
            };
            let mut all = Vec::new();
            for name in ["a", "b"] {
                let mut responses = start(name);
                assert!(poll(&mut responses).is_none());
                assert_eq!(log.take(), [&format!("ask {name}"), "subscribe"]);
                all.push(responses);
            }
            let mut refused = start("c");
            let response = poll(&mut refused).unwrap();
            assert_eq!(response.errors[0].message, "not for c");
            assert_eq!(read(&response), value!(null));
            assert!(refused.next().now_or_never().unwrap().is_none());
            assert_eq!(log.take(), ["ask c"]);

            hub.send(FieldValue::value(1)).unwrap();
            for responses in &mut all {
                let response = poll(responses).unwrap();
                assert_eq!(response.errors, []);
                assert_eq!(read(&response), value!({ "jobs": { "plain": 1 } }));
            }
            assert_eq!(log.take(), ["resolve"]);
        }
    }
}
