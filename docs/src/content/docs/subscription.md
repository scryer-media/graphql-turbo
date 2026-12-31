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

## Serving them

A client subscribes over a [WebSocket](websockets.md), or over HTTP as a stream of parts, which [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) both have. In a program, `Schema::execute_stream` returns the responses.
