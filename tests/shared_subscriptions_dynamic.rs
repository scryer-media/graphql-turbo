// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Events of a dynamic schema that are resolved once for all subscribers that ask for the
//! same.

#![cfg(all(feature = "dynamic-schema", feature = "shared-subscriptions"))]

use std::sync::{Arc, Mutex};

use futures_util::{FutureExt, StreamExt, stream::BoxStream};
use graphql_turbo::{
    Context, DocumentCacheOptions, ErrorCode, Request, Response, Result, Value, dynamic::*,
    shared_subscriptions::*, value,
};

#[path = "support/tasks.rs"]
#[allow(dead_code)]
mod tasks;

use tasks::{NoTimer, Tasks};

type Hub = SharedEvents<FieldValue<'static>>;

/// The events whose number was asked for.
type Calls = Arc<Mutex<Vec<i32>>>;

struct Viewer(&'static str);

fn is_admin(ctx: &Context<'_>) -> Result<()> {
    match ctx.data::<Viewer>()?.0 {
        "admin" => Ok(()),
        _ => Err("not for you".into()),
    }
}

fn schema(hub: &Hub, calls: &Calls) -> Schema {
    let int = || TypeRef::named(TypeRef::INT);
    let calls = calls.clone();
    let number = Field::new("number", int(), move |ctx| {
        let number = *ctx.parent_value.try_downcast_ref::<i32>().unwrap();
        calls.lock().unwrap().push(number);
        FieldFuture::from_value(Some(Value::from(number)))
    });
    let viewer = Field::new("viewer", TypeRef::named(TypeRef::STRING), |ctx| {
        let name = ctx.data::<Viewer>().map(|viewer| Value::from(viewer.0));
        FieldFuture::new(async move { name.map(Some) })
    });
    let sees = Field::new("sees", TypeRef::named(TypeRef::STRING), |ctx| {
        let name = ctx.data::<Viewer>().map(|viewer| Value::from(viewer.0));
        FieldFuture::new(async move { name.map(Some) })
    });
    let secret = Field::new("secret", int(), |_| {
        FieldFuture::from_value(Some(Value::from(1)))
    });
    let job = Object::new("Job")
        .field(number)
        .field(sees)
        .field(viewer.not_shared())
        .field(secret.guard(is_admin));
    let query =
        Object::new("Query").field(Field::new("ready", int(), |_| FieldFuture::Value(None)));
    let (jobs, numbers) = (hub.clone(), hub.clone());
    let subscription = Subscription::new("Subscription")
        .field(SubscriptionField::shared(
            "job",
            TypeRef::named_nn("Job"),
            move |ctx| {
                let events = jobs.subscribe();
                SharedFieldFuture::new(async move {
                    let refuses = ctx.data_opt::<bool>().copied().unwrap_or_default();
                    match refuses {
                        true => Err("no events".into()),
                        false => Ok(events),
                    }
                })
            },
        ))
        .field(SubscriptionField::new(
            "own",
            TypeRef::named_nn("Job"),
            move |_| {
                let numbers = numbers.subscribe();
                SubscriptionFieldFuture::new(async move {
                    Ok(numbers.map(|event| {
                        let number = *event?.try_downcast_ref::<i32>()?;
                        Ok(FieldValue::owned_any(number))
                    }))
                })
            },
        ));
    Schema::build("Query", None, Some("Subscription"))
        .register(job)
        .register(query)
        .register(subscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap()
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

fn subscribe(schema: &Schema, request: impl Into<Request>) -> Responses {
    let mut responses = schema.execute_stream(request).boxed();
    assert!(poll(&mut responses).is_none());
    responses
}

fn read(response: &Response) -> Value {
    serde_json::from_str(&serde_json::to_string(&response.data).unwrap()).unwrap()
}

#[test]
fn an_event_is_resolved_once_for_all_who_ask_for_the_same() {
    let (hub, calls) = (
        Hub::new(Tasks, NoTimer, SharedOptions::new(4, Lag::End)),
        Calls::default(),
    );
    let schema = schema(&hub, &calls);
    for (query, name, resolved) in [
        ("subscription { job { number } }", "job", vec![3]),
        ("subscription { own { number } }", "own", vec![3, 3]),
    ] {
        let mut all = [subscribe(&schema, query), subscribe(&schema, query)];
        hub.send(FieldValue::owned_any(3)).unwrap();
        for responses in &mut all {
            let response = poll(responses).unwrap();
            assert_eq!(response.errors, []);
            let expected = match name {
                "job" => value!({ "job": { "number": 3 } }),
                _ => value!({ "own": { "number": 3 } }),
            };
            assert_eq!(read(&response), expected);
        }
        assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), resolved);
    }
}

#[test]
fn what_is_not_the_same_for_all_is_not_shared() {
    let (hub, calls) = (
        Hub::new(Tasks, NoTimer, SharedOptions::new(4, Lag::End)),
        Calls::default(),
    );
    let schema = schema(&hub, &calls);
    let cause = |cause: &str, field: &str| {
        Err(format!(
            "the field `Job.{field}` is not the same for all subscribers: {cause}"
        ))
    };
    for (field, admin, other, times, check) in [
        (
            "viewer",
            value!("admin"),
            value!("other"),
            2,
            cause("it is marked with `shared = false`", "viewer"),
        ),
        (
            "secret",
            value!(1),
            value!(null),
            2,
            cause("it has a guard", "secret"),
        ),
        // A shared event has no data of a request.
        ("sees", value!(null), value!(null), 1, Ok(())),
    ] {
        let query = format!("subscription {{ job {{ number of: {field} }} }}");
        let request = |name| Request::new(&query).data(Viewer(name));
        let mut all = [
            (admin, subscribe(&schema, request("admin"))),
            (other, subscribe(&schema, request("other"))),
        ];
        hub.send(FieldValue::owned_any(1)).unwrap();
        for (expected, responses) in &mut all {
            let response = poll(responses).unwrap();
            let expected = value!({ "job": { "number": 1, "of": (expected.clone()) } });
            assert_eq!(read(&response), expected, "{field}");
        }
        assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), vec![1; times]);
        let found = schema.check_shared_subscription(query.as_str());
        let found = found.now_or_never().unwrap();
        assert_eq!(found.map_err(|why| why.to_string()), check);
    }
    let check = schema.check_shared_subscription("subscription { own { number } }");
    let Some(Err(NotShared::FieldNotShared { field, .. })) = check.now_or_never() else {
        panic!("the field has no hub")
    };
    assert_eq!(field, "Subscription.own");
}

#[test]
fn an_error_of_the_resolver_or_the_hub_is_the_last_response() {
    let (hub, calls) = (
        Hub::new(Tasks, NoTimer, SharedOptions::new(1, Lag::End)),
        Calls::default(),
    );
    let schema = schema(&hub, &calls);
    let query = "subscription { job { number } }";
    let mut refused = schema
        .execute_stream(Request::new(query).data(true))
        .boxed();
    assert_eq!(poll(&mut refused).unwrap().errors[0].message, "no events");
    assert!(refused.next().now_or_never().unwrap().is_none());

    let viewer = Request::new("subscription { job { viewer } }").data(Viewer("a"));
    for request in [Request::new(query), viewer] {
        let mut slow = subscribe(&schema, request);
        hub.send(FieldValue::owned_any(1)).unwrap();
        hub.send(FieldValue::owned_any(2)).unwrap();
        let response = poll(&mut slow).unwrap();
        assert_eq!(response.errors[0].code, Some(ErrorCode::SubscriptionLagged));
        assert!(slow.next().now_or_never().unwrap().is_none());
    }
}
