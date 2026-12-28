// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The same as in `interrupted.rs` for a dynamic schema: a request that nobody waits
//! for any more, and one in which something panics, leave nothing behind.

#![cfg(feature = "dynamic-schema")]

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;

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

use futures_util::{StreamExt, stream};
use graphql_turbo::{
    Error, IntWidth, Response, Value,
    dynamic::{
        Field, FieldFuture, FieldValue, InputObject, InputValue, Interface, InterfaceField, Object,
        ResolverContext, Scalar, Schema, SchemaBuilder, Subscription, SubscriptionField,
        SubscriptionFieldFuture, TypeRef, Union,
    },
};

/// How many values there are.
#[derive(Clone, Default)]
struct Live(Arc<AtomicIsize>);

impl Live {
    fn item(&self) -> Item {
        self.0.fetch_add(1, Ordering::Relaxed);
        Item(self.clone())
    }

    fn value(&self) -> FieldValue<'static> {
        FieldValue::owned_any(self.item())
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
async fn turns(count: i64) {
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

fn turns_of(ctx: &ResolverContext<'_>) -> i64 {
    ctx.args.try_get("turns").unwrap().i64().unwrap()
}

fn live_of(ctx: &ResolverContext<'_>) -> Live {
    ctx.data_unchecked::<Live>().clone()
}

fn waits(field: Field) -> Field {
    field.argument(InputValue::new("turns", TypeRef::named_nn(TypeRef::INT)))
}

/// A field that is there after a few turns.
fn later(name: &str, ty: TypeRef, make: fn(&Live) -> FieldValue<'static>) -> Field {
    waits(Field::new(name, ty, move |ctx| {
        FieldFuture::new(async move {
            let live = live_of(&ctx);
            let held = live.item();
            turns(turns_of(&ctx)).await;
            drop(held);
            Ok(Some(make(&live)))
        })
    }))
}

fn item() -> Object {
    let nn = || TypeRef::named_nn("Item");
    Object::new("Item")
        .implement("Node")
        .field(Field::new(
            "text",
            TypeRef::named_nn(TypeRef::STRING),
            |ctx| {
                // It is the one that is asked for.
                ctx.parent_value.try_downcast_ref::<Item>().unwrap();
                FieldFuture::from_value(Some(Value::from("text")))
            },
        ))
        .field(later("later", nn(), Live::value))
        .field(later("node", TypeRef::named_nn("Node"), |live| {
            live.value().with_type("Item")
        }))
        .field(later("any", TypeRef::named_nn("Any"), |live| {
            live.value().with_type("Item")
        }))
        .field(later("list", TypeRef::named_nn_list_nn("Item"), |live| {
            FieldValue::list((0..3).map(|_| live.value()).collect::<Vec<_>>())
        }))
        // An item is not what the type says, after two that are.
        .field(later("wrong", TypeRef::named_nn_list_nn("Item"), |live| {
            FieldValue::list([live.value(), live.value(), FieldValue::NULL])
        }))
        .field(waits(Field::new("fails", nn(), |ctx| {
            FieldFuture::new(async move {
                let _held = live_of(&ctx).item();
                turns(turns_of(&ctx)).await;
                Err::<Option<FieldValue<'_>>, _>(Error::new("failed"))
            })
        })))
        .field(waits(Field::new("panics", nn(), |ctx| {
            FieldFuture::new(async move {
                let _held = live_of(&ctx).item();
                turns(turns_of(&ctx)).await;
                if turns_of(&ctx) >= 0 {
                    panic!("asked to");
                }
                Ok(FieldValue::NONE)
            })
        })))
        .field(Field::new("panicsAtOnce", nn(), |ctx| {
            let _held = live_of(&ctx).item();
            panic!("asked to")
        }))
        .field(
            Field::new("touchy", TypeRef::named("Touchy"), |ctx| {
                let text = ctx.args.try_get("text").unwrap().as_value().clone();
                FieldFuture::from_value(Some(text))
            })
            .argument(InputValue::new("text", TypeRef::named_nn("Touchy"))),
        )
        .field(
            Field::new("number", TypeRef::named_nn(TypeRef::INT), |ctx| {
                let input = ctx.args.try_get("input").unwrap().object().unwrap();
                FieldFuture::from_value(input.get("number").map(|it| it.as_value().clone()))
            })
            .argument(InputValue::new("input", TypeRef::named_nn("Numbers"))),
        )
}

fn schema(build: impl FnOnce(SchemaBuilder) -> SchemaBuilder) -> (Schema, Live, Log) {
    let (live, log) = (Live::default(), Log::default());
    fn root(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
        FieldFuture::Value(Some(live_of(&ctx).value()))
    }
    let query = Object::new("Query")
        .field(Field::new("item", TypeRef::named_nn("Item"), root))
        .field(Field::new("maybe", TypeRef::named("Item"), root));
    let mutation = Object::new("Mutation").field(
        waits(Field::new("write", TypeRef::named_nn("Item"), |ctx| {
            FieldFuture::new(async move {
                let name = ctx.args.try_get("name")?.string()?;
                let log = ctx.data_unchecked::<Log>();
                log.add(format!("{name} begins"));
                let _held = live_of(&ctx).item();
                turns(turns_of(&ctx)).await;
                assert!(name != "panics", "asked to");
                log.add(format!("{name} ends"));
                Ok(Some(live_of(&ctx).value()))
            })
        }))
        .argument(InputValue::new("name", TypeRef::named_nn(TypeRef::STRING))),
    );
    let subscription = Subscription::new("Subscription").field(
        SubscriptionField::new("items", TypeRef::named_nn("Item"), |ctx| {
            SubscriptionFieldFuture::new(async move {
                let (live, count) = (live_of(&ctx), turns_of(&ctx));
                let held = live.item();
                turns(count).await;
                Ok(stream::iter(0..3).then(move |_| {
                    let item = held.0.value();
                    async move {
                        turns(count).await;
                        Ok(item)
                    }
                }))
            })
        })
        .argument(InputValue::new("turns", TypeRef::named_nn(TypeRef::INT))),
    );
    let touchy = Scalar::new("Touchy").validator(|value| {
        assert!(*value != Value::from("panics"), "asked to");
        Ok::<_, String>(())
    });
    let text = InterfaceField::new("text", TypeRef::named_nn(TypeRef::STRING));
    let builder = Schema::build("Query", Some("Mutation"), Some("Subscription"))
        .register(query)
        .register(mutation)
        .register(subscription)
        .register(item())
        .register(touchy)
        .register(Interface::new("Node").field(text))
        .register(Union::new("Any").possible_type("Item"))
        .register(
            InputObject::new("Numbers")
                .field(InputValue::new("number", TypeRef::named_nn(TypeRef::INT))),
        )
        .data(live.clone())
        .data(log.clone())
        .document_cache(Default::default());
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
    format!("{} {:?}", response.data, response.errors)
}

const QUERIES: &[(&str, bool)] = &[
    (
        "{ item { a: later(turns: 3) { text } b: later(turns: 1) { node(turns: 1) { text } } list(turns: 2) { later(turns: 1) { text } } } }",
        true,
    ),
    (
        "{ item { any(turns: 2) { ... on Item { list(turns: 1) { text } } } touchy(text: \"a\") number(input: {number: 7}) } }",
        true,
    ),
    // What waits next to what fails is dropped.
    (
        "{ maybe { later(turns: 9) { text } b: later(turns: 1) { fails(turns: 1) { text } } } item { later(turns: 9) { text } } }",
        false,
    ),
    (
        "{ maybe { list(turns: 1) { a: later(turns: 5) { text } wrong(turns: 1) { text } } } }",
        false,
    ),
];

#[test]
fn a_query_that_is_dropped() {
    for limit in [64 * 1024, 40] {
        let (schema, live, _) = schema(|builder| builder.limit_response_bytes(limit));
        for (query, is_ok) in QUERIES {
            let expected = poll_for(schema.execute(*query), 200).unwrap();
            assert_eq!(expected.is_ok(), *is_ok && limit > 40, "{expected:?}");
            let expected = text(&expected);
            live.assert_none(query);
            // One that is too long may end before anything waits.
            let polls = sweep(query, |polls| {
                let response = poll_for(schema.execute(*query), polls);
                let done = response.is_some();
                drop(response);
                live.assert_none(query);
                // The next one on the same schema.
                let next = poll_for(schema.execute(*query), 200).unwrap();
                assert_eq!(text(&next), expected, "after {polls} polls");
                done
            });
            assert!(polls > usize::from(limit > 40));
        }
    }
}

#[test]
fn a_mutation_that_is_dropped() {
    let (schema, live, log) = schema(|builder| builder);
    let query = "mutation { a: write(name: \"a\", turns: 2) { later(turns: 1) { text } } \
        b: write(name: \"b\", turns: 0) { text } c: write(name: \"c\", turns: 1) { text } }";
    let expected = text(&poll_for(schema.execute(query), 200).unwrap());
    let all = log.take();
    assert_eq!(
        all,
        [
            "a begins", "a ends", "b begins", "b ends", "c begins", "c ends"
        ]
    );
    let mut seen = 0;
    sweep(query, |polls| {
        let response = poll_for(schema.execute(query), polls);
        // Nothing was begun after the drop, and nothing before its turn.
        let done = log.take();
        assert!(all.starts_with(&done), "{polls}: {done:?}");
        assert!(done.len() >= seen);
        seen = done.len();
        live.assert_none(query);
        response.is_some_and(|response| {
            assert_eq!(text(&response), expected);
            assert_eq!(done, all);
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
            .map(|response| response.data.to_string())
            .collect::<Vec<_>>();
        let done = poll_for(responses, polls);
        live.assert_none(query);
        done.is_some_and(|responses| {
            assert_eq!(responses, ["{items: {later: {text: \"text\"}}}"; 3]);
            true
        })
    });
    assert!(polls > 8);
}

const PANICS: &[&str] = &[
    "{ item { panics(turns: 0) { text } } }",
    "{ item { a: later(turns: 3) { text } panics(turns: 1) { text } b: list(turns: 1) { text } } }",
    "{ item { list(turns: 1) { a: later(turns: 2) { text } panics(turns: 1) { text } } later(turns: 5) { text } } }",
    "{ maybe { node(turns: 1) { ... on Item { panicsAtOnce { text } } } } item { later(turns: 9) { text } } }",
    "{ item { later(turns: 1) { a: touchy(text: \"panics\") text } } }",
    "mutation { a: write(name: \"a\", turns: 1) { text } b: write(name: \"panics\", turns: 1) { text } c: write(name: \"c\", turns: 0) { text } }",
];

#[test]
fn a_panic_is_that_of_one_request() {
    std::panic::set_hook(Box::new(|_| {}));
    let (schema, live, log) = schema(|builder| builder.int_width(IntWidth::Bits64));
    let (other, ..) = self::schema(|builder| builder);
    let expected: Vec<String> = QUERIES
        .iter()
        .map(|(query, _)| text(&poll_for(schema.execute(*query), 200).unwrap()))
        .collect();
    let panics = |run: &dyn Fn()| assert!(catch_unwind(AssertUnwindSafe(run)).is_err());
    let round = || {
        for query in PANICS {
            panics(&|| drop(poll_for(schema.execute(*query), 200)));
            live.assert_none(query);
            assert!(!log.take().contains(&"c begins".to_string()));

            // The rules of the other schema are not those of the first.
            let long = "{ item { number(input: {number: 5000000000}) } }";
            let response = poll_for(schema.execute(long), 200).unwrap();
            assert_eq!(text(&response), "{item: {number: 5000000000}} []");
            let response = poll_for(other.execute(long), 200).unwrap();
            assert_eq!(response.errors.len(), 1, "{query}");

            for ((query, _), expected) in QUERIES.iter().zip(&expected) {
                let response = poll_for(schema.execute(*query), 200).unwrap();
                assert_eq!(&text(&response), expected);
            }
            live.assert_none(query);
        }
        let query = "subscription { items(turns: 1) { panics(turns: 1) { text } } }";
        panics(&|| {
            let _ = poll_for(schema.execute_stream(query).count(), 200);
        });
        live.assert_none(query);
    };
    // What the caches and the thread keep is there after a few.
    (0..3).for_each(|_| round());
    let start = counting::Start::now();
    (0..20).for_each(|_| round());
    assert_eq!(start.cost().kept, 0);
    drop(std::panic::take_hook());
}
