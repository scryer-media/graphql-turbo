---
title: Subscription
---

A subscription resolver returns a [`Stream`](https://docs.rs/futures-core/0.3/futures_core/stream/trait.Stream.html) or a `Result` containing a stream. Each item triggers a response for the client's selection. Use the arguments to choose which events to produce.

The first tick is immediate. Subsequent ticks are one second apart. Each tick adds `step` to the counter, saturating at the limits of `i32`.

```rust
# extern crate graphql_turbo;
use std::time::Duration;
use graphql_turbo::futures_util::{Stream, StreamExt};
# extern crate tokio_stream;
# extern crate tokio;
use graphql_turbo::*;

struct Subscription;

#[Subscription]
impl Subscription {
    async fn integers(&self, #[graphql(default = 1)] step: i32) -> impl Stream<Item = i32> {
        let mut value = 0_i32;
        tokio_stream::wrappers::IntervalStream::new(tokio::time::interval(Duration::from_secs(1)))
            .map(move |_| {
                value = value.saturating_add(step);
                value
            })
    }
}
```

## Errors

When the resolver itself returns `Err`, there is no stream, and the error is the only response. When the [source stream](https://spec.graphql.org/September2026/#sec-Source-Stream) yields `Err`, the server sends one error response and ends the subscription. If a field fails while resolving an event, only that response contains the error. The next event can still arrive.

For a failure that should not end the subscription, return a type that has it as a value, such as a union:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::stream::{self, Stream, StreamExt},
    *,
};

#[derive(SimpleObject)]
struct Reading {
    celsius: f64,
}

#[derive(SimpleObject)]
struct SensorFailure {
    message: String,
}

#[derive(Union)]
enum Measurement {
    Reading(Reading),
    Failure(SensorFailure),
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn measurements(&self) -> impl Stream<Item = Result<Measurement>> {
        stream::iter([
            Ok(Measurement::Failure(SensorFailure { message: "no signal".into() })),
            Ok(Measurement::Reading(Reading { celsius: 21.5 })),
            Err("the sensor is gone".into()),
            Ok(Measurement::Reading(Reading { celsius: 0.0 })),
        ])
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
let query = "subscription { measurements { ... on Reading { celsius } ... on SensorFailure { message } } }";
let responses: Vec<_> = schema.execute_stream(query).collect().await;
assert_eq!(responses.len(), 3);
assert_eq!(responses[0].data, value!({ "measurements": { "message": "no signal" } }));
assert_eq!(responses[1].data, value!({ "measurements": { "celsius": 21.5 } }));
assert_eq!(responses[2].errors[0].message, "the sensor is gone");
# }
```

## Several events at once

An event is resolved, and its response is sent, before the next one is taken from the stream. If the fields of an event wait for a database and events come faster than that, let the server resolve several of them at the same time:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{futures_util::stream::{self, Stream, StreamExt}, *};

struct Order(i32);

#[Object]
impl Order {
    async fn total(&self) -> i32 {
        // This would ask the database.
        self.0 * 10
    }
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn orders(&self) -> impl Stream<Item = Order> {
        stream::iter([Order(1), Order(2), Order(3)])
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, Subscription)
    .subscription_events_at_once(16)
    .finish()
    .unwrap();

let responses: Vec<_> = schema.execute_stream("subscription { orders { total } }").collect().await;
assert_eq!(responses[0].data, value!({ "orders": { "total": 10 } }));
assert_eq!(responses[2].data, value!({ "orders": { "total": 30 } }));
# }
```

The responses come in the order of the stream, so an event that takes long holds back those after it. An `Err` of the stream still is the last response. The server takes no more events than these before the client has the first of their responses. For each it may hold a whole response, and the [limits](limits.md) are for one event, so the number is also a factor of the memory that a subscription can take. It can be 256 at most, and `finish` returns an error for more, or for 0.

The hooks of an [extension](extensions.md) run for each event, and with this those of several events at the same time. A dynamic schema has the same setting.

## Serving them

A client subscribes over a [WebSocket](websockets.md), or over HTTP as a stream of parts, which [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) both have. In a program, `Schema::execute_stream` returns the responses.
