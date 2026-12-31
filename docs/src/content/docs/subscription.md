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

The hooks of an [extension](extensions.md) run for each event, and with this those of several events at the same time. A dynamic schema has the same setting. It has no effect on a [shared field](#one-event-for-many-subscribers), whose events are resolved once anyway.

## One event for many subscribers

> **What is shared is seen by all who share it.** Share a field only if every client that may ask for it within one scope sees the same value. Give clients who see something else a scope of their own, or mark the field with `#[graphql(shared = false)]`.

Each subscriber usually has a stream of its own, and each event is resolved for it alone. With 5,000 clients on one subscription, that is 5,000 times. With the feature `shared-subscriptions`, an event is resolved and written to JSON once for all who ask for the same. The events are sent to a hub of the module `shared_subscriptions`: `SharedEvents` has one topic, and `SharedTopics` has one for each key. The field has `#[graphql(shared)]` and returns the `SharedStream` of the hub:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::StreamExt,
    runtime::{TokioSpawner, TokioTimer},
    shared_subscriptions::*,
    *,
};

#[derive(SimpleObject)]
struct Progress {
    percent: u8,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Tenant(u32);

struct Subscription {
    jobs: SharedTopics<u32, Progress>,
}

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn job_progress(&self, ctx: &Context<'_>, id: u32) -> Result<SharedStream<Progress>> {
        let tenant = ctx.data::<Tenant>()?.clone();
        Ok(self.jobs.subscribe_scoped(&id, tenant))
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main]
# async fn main() {
let options = SharedOptions::new(32, Lag::Skip);
let jobs = SharedTopics::new(TokioSpawner::current(), TokioTimer::default(), options);
let subscription = Subscription { jobs: jobs.clone() };
let schema = Schema::new(Query, EmptyMutation, subscription).unwrap();
let query = "subscription { jobProgress(id: 7) { percent } }";

// Fails if someone adds a field to the query that cannot be shared.
schema.check_shared_subscription(query).await.unwrap();

let mut responses = schema.execute_stream(Request::new(query).data(Tenant(1))).boxed();
# assert!(futures_util::FutureExt::now_or_never(responses.next()).is_none());
// Without a subscriber to this key, it would only drop the event.
let sent = jobs.send(&7, Progress { percent: 40 }).unwrap();
assert_eq!(sent.subscribers(), 1);
let response = responses.next().await.unwrap();
assert_eq!(response.data, value!({ "jobProgress": { "percent": 40 } }));
# }
```

Subscribers of one topic share an event if they sent the same text, operation name and variables, and have the same scope. `subscribe` has one scope for everyone, and `subscribe_scoped` takes a value, such as a tenant or a role.

The resolvers below the field see the data of the schema and the scope, as `ctx.data::<Tenant>()`. `SharedOptions::data` makes data for each resolution, such as a `DataLoader`. The subscription field itself, with its guard, its arguments and the guards of these, runs for each subscriber and has its data.

> **A resolver below a shared field that reads data of the request or the connection must have `shared = false`.** While an event is resolved for several subscribers there is no such data: `ctx.data` returns the usual error for data that does not exist, and `ctx.data_opt` returns `None`. A subscriber that resolves its events itself has the data, so without the mark the same query gets one answer or the other.

A shared event is resolved on a task of its own, which the spawner of the hub starts. That is the first argument of `SharedTopics::new` and `SharedEvents::new`, and the same as for a [`DataLoader`](dataloader.md): `TokioSpawner::current()` with the feature `tokio`, and an implementation of `runtime::Spawn` for another runtime. The second one is a timer, as there. Only a hub with a [minimum interval](#only-the-newest-events) waits for it.

As the task is that of no subscriber, a resolver there does not see the task-locals, the thread-locals or the current tracing span of any of them. To have a span around the work, or a task-local in it, give the hub a `Spawn` of your own that wraps the future and passes it to the other spawner; the documentation of the module `shared_subscriptions` has one for a span. A `Spawn` has to start a task: one that runs the future inside of `spawn_obj` would run it in the task of one subscriber, and what that one sees would be in the answer of all.

Resolvers that compute for long hold up a thread of the runtime there as anywhere else. A `Spawn` that runs the future on a pool of threads for blocking work, such as `spawn_blocking` of Tokio with `Handle::block_on` in it, keeps them off those threads. It has its costs: a thread for as long as each event is resolved, also while its resolvers wait, from a pool that has a limit and that the program uses for other things, and work that goes on when all subscribers have left. So use it only for a hub whose resolvers compute more than they wait.

If a resolver panics, or the runtime drops the task, each subscriber that waits for the event gets an error with the code `SHARED_EVENT_FAILED`, and its subscription goes on with the next event. The event is not resolved again for them. If a resolver panicked, nor is it for a subscriber that comes later and asks for the same: that one gets the error too, for as long as the hub keeps the event. This has two limits:

- A topic remembers up to 64 groups that have no subscribers any more. With one more it forgets the oldest, and a subscriber that comes later and asks for the same as that group has the resolver called again.
- Without `SharedOptions::replay`, a subscriber that comes into a group whose members have all taken the event, while its resolvers still run, has it resolved a second time. A resolver that panics may then do so in both.

A subscriber resolves its events itself, with the data of its request beside that of its scope, if

- its selection has a field with a [guard](field_guard.md), one that can take an [input with a guard](field_guard.md#the-fields-of-an-input-object), or a field or type with `shared = false`, also behind an interface;
- its selection has a [custom directive](custom_directive.md);
- the topic has more groups in its scope than `SharedOptions::max_groups` allows, which is 64 by default, or its WebSocket connection is in an eighth of that number already;
- it came with files, or an [extension](extensions.md) replaced its document;
- the schema has an [extension that does not say](extensions_inner_working.md#events-for-many-subscribers) that events may be shared. Those of an application do not until they say so.

One event is also not shared if the subscriber is the first to ask for it while its WebSocket connection already has another event that is being resolved for several subscribers. So the [limits of a connection](websockets.md#limits) hold for a client that makes many subscriptions.

This happens in the task of the subscriber, as with any other subscription, whose task-locals and span the resolvers then see.

`Schema::check_shared_subscription` tells which of these it is, except for the number of groups. A subscriber that found no room looks for its group again before each event. `NotShared::PerSubscriber` has the field and the cause. Use it in the tests of your application. In production, `stats` of a hub returns the number of its topics, groups and subscribers, of the subscribers in no group, and of the events that a subscriber did not get.

A hub keeps the events that some subscriber has yet to take, up to the capacity in its `SharedOptions`. `send` waits for nobody. `Lag` says what happens to a subscriber that is further behind: with `Lag::Skip` it goes on with the oldest event that is kept, and with `Lag::End` its subscription ends with the error `SUBSCRIPTION_LAGGED`.

A topic keeps the answers with their events, up to `SharedOptions::max_bytes`, which is 64 MiB by default. If they are longer, answers go and events stay: the group with the most bytes loses its oldest answer, and a subscriber that still needs it has the event resolved once more. So long answers of one group or scope take neither events nor answers from another one that has less than its part of the room. All topics of a hub together have `SharedOptions::max_total_bytes`, four times as many by default. If that is too little, it is the topic with the most that loses its oldest answer, whoever has the new one, and one that has no more than an equal part loses none. What subscribers remember for `distinct` is among them in the same way. `stats` says how many bytes there are, and how often there was no room.

A `SharedTopics` has a topic for a key only while someone is subscribed to it, and at most `max_topics` of them, which is 10,000 by default. More are refused with `TOO_MANY_SUBSCRIPTION_TOPICS`. So is any other one for a WebSocket connection that is in a 32nd of so many topics, or in 16 if that is more, whoever else is subscribed there. One that it has left does not count. So with the default a client can follow 313 keys at once: if yours follow more, set `max_topics` to 32 times as many.

A hub knows no other client than a WebSocket connection. Over plain HTTP, as with server-sent events or a multipart response, one client could take all of the topics, or have the events that `replay` keeps forgotten. Say who it is, and the same limits hold for it, over all of its connections:

```rust,ignore
let user: &UserId = ctx.data()?;
Ok(self.topics.subscribe(&id).for_client(user.clone()))
```

Take what your application found out when the client signed in, not a header that anyone can choose. This bounds the topics and groups that a client is in, and not its subscriptions to one topic: do that in front of the server. And refuse a key that does not exist before you subscribe to it.

**Bound how many connections a person can have, too.** The limits are for each client, and without `for_client` that is each WebSocket connection:

- A client can be in an eighth of the groups of a topic, so eight of them with different queries can take all 64. Whoever subscribes after that with another query has each event resolved alone.
- A client can be in a 32nd of the topics, so 32 of them can take all.
- The bytes of answers are shared among the topics, and among the subscriptions that remember answers for `distinct`, and not among clients. One client with many of them has as many parts. Then others lose answers sooner. They lose no event for that, but it may be resolved again, or an answer sent twice.

With `for_client`, all connections of a person are one client for the first two.

`send` returns how many subscribers the event is for, or `NotSent::Closed` with the event after `close`. **Close a hub that a schema has, as in the example, when the application stops or has no more events.** Then the streams of the subscribers end once they have what was sent, and a new subscription fails with `SUBSCRIPTION_CLOSED`. To drop your own handle is not enough: a running subscription keeps its schema, and so the hub in it. `SharedTopics::close_topic` ends the subscriptions to one key, which can be used again.

- A resolver with side effects runs once for all who share the event.
- An [extension](extensions.md) has its `execute` called for each subscriber, around the shared answer, and its `resolve` once for all of them or not at all, [as it says](extensions_inner_working.md#events-for-many-subscribers).
- What an answer uses up of the [limits](limits.md) counts for each subscriber, as if it had resolved the event itself.
- `subscription_events_at_once` has no effect on a field with `shared`. The events are resolved and sent in the order of the hub.
- In a dynamic schema, `SubscriptionField::shared` is such a field, and `Field::not_shared` marks one that differs between subscribers.

### Only the newest events

A subscriber that is slower than the events gets all of them late, or loses the oldest ones. If a newer event says all that an older one did, such as a price, it is better to leave out the older one. The options of the hub say how. All of them are off by default, and can be used together:

| Option of `SharedOptions` | What it does |
|---|---|
| `delivery(Delivery::Latest)` | Only the newest event waits for a slow subscriber |
| `delivery(Delivery::latest_by_key(max_keys, key))` | The newest event of each key waits for it |
| `min_interval(duration)` | Sends at most one event in this time, or one for each key. The newest of those that came meanwhile follows when the time is over |
| `replay()` | A new subscriber first gets the newest event, or that of each key, and then those that come |
| `distinct()` | Does not send a subscriber the same answer twice in a row, or twice in a row for a key |
| `report_skipped()` | Tells the client how many events it was not sent |

A price ticker uses all of them:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::time::Duration;
# use graphql_turbo::{
#     futures_util::StreamExt,
#     runtime::{TokioSpawner, TokioTimer},
#     shared_subscriptions::*,
#     *,
# };
#[derive(SimpleObject)]
struct Price {
    symbol: &'static str,
    cents: u32,
}

struct Subscription {
    prices: SharedEvents<Price>,
}

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn prices(&self) -> SharedStream<Price> {
        self.prices.subscribe()
    }
}

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
// No more than 1,000 symbols, and four prices a second for each.
let options = SharedOptions::new(32, Lag::Skip)
    .delivery(Delivery::latest_by_key(1_000, |price: &Price| price.symbol))
    .min_interval(Duration::from_millis(250))
    .replay()
    .distinct()
    .report_skipped();
let prices = SharedEvents::new(TokioSpawner::current(), TokioTimer::default(), options);
let subscription = Subscription { prices: prices.clone() };
let schema = Schema::new(Query, EmptyMutation, subscription).unwrap();
// This is what a task that reads the prices from elsewhere does with each of them.
let send = |symbol, cents| match prices.send(Price { symbol, cents }) {
    Ok(_) => true,
    // More than 1,000 symbols within an interval. The next price of this one may do.
    Err(NotSent::TooManyKeys(price)) => {
        eprintln!("the price of {} is not sent", price.symbol);
        true
    }
    // The hub was closed, so there is nobody to send to, and the task can end.
    Err(_) => false,
};

// Nobody is there yet. The first price of each symbol goes out at once, and is kept.
send("ABC", 100);
send("XYZ", 700);

let query = "subscription { prices { symbol cents } }";
let mut responses = schema.execute_stream(query).boxed();
let mut next = async || responses.next().await.unwrap();
assert_eq!(next().await.data, value!({ "prices": { "symbol": "ABC", "cents": 100 } }));
assert_eq!(next().await.data, value!({ "prices": { "symbol": "XYZ", "cents": 700 } }));

// Within the 250 milliseconds only the last one counts.
send("ABC", 101);
send("ABC", 102);
let response = next().await;
assert_eq!(response.data, value!({ "prices": { "symbol": "ABC", "cents": 102 } }));
assert_eq!(
    response.extensions["skippedEvents"],
    value!([{ "count": 1, "cause": "PACED" }]),
);
# }
```

What an answer says is never changed, and none of this changes who shares it. For the order:

- By default, and with `Delivery::Latest`, a subscriber gets the events in the order in which they are sent.
- With `latest_by_key`, it gets those of each key in their order. The keys wait in a line, and the subscriber takes the first one for each answer. The keys with events since it took one last go to the end of the line, the one whose newest event is the oldest first. The hub does not know which of them had an event first, as it keeps only the newest event of each key. A key that is in the line keeps its place when there is a newer event of it. So a key with many events does not hold up the others: each is among the next `max_keys` that are taken.

The keys come from your events, so `max_keys` bounds them. If some subscriber has yet to take the events of more keys, the oldest event goes, and `Lag` says what happens to that subscriber. If more keys than that have events within one interval, `send` returns `NotSent::TooManyKeys` with the event, which nobody gets. Log it, or send it again after the interval.

The keys of topics and events, and the scopes, are compared, hashed and copied while the hub is locked. So their `Eq`, `Hash` and `Clone` must not use the hub, nor wait for anything.

The minimum interval is for all subscribers, and an event that is replaced within it is not even resolved. If the hub is closed, or the runtime drops the task that waits, what is held goes out at once. If the last subscriber leaves and there is no `replay`, it is dropped.

With `replay`, a hub keeps its newest event also if nobody is subscribed. A `SharedTopics` then has a topic for each key that you send an event to. These count for `max_topics`, and the ones that were not used for the longest time are forgotten first, never one with subscribers. `close_topic` forgets the event of a key.

`distinct` compares the `data` of the answers, and an answer with errors is always sent. For the client, the notice of `report_skipped` is in the `extensions` of the next answer after the events that were left out:

```json
{
  "data": { "prices": { "symbol": "ABC", "cents": 102 } },
  "extensions": { "skippedEvents": [{ "count": 1, "cause": "PACED" }] }
}
```

The causes are `LAGGED` for events that were no longer kept, `CONFLATED` for those that a newer one replaced before the subscriber was ready, and `PACED` for those within an interval. If a subscriber has lost more keys than `max_keys`, `LAGGED` can count some that were replaced, so it may be too high, but it is never too low.

**With `distinct` or `report_skipped`, each field that returns a stream of the hub needs `#[graphql(shared)]`**, as only such a field has answers of the hub. Another field has the error `SUBSCRIPTION_NOT_SHARED` in place of events, and so has code of yours that reads a stream of the hub itself. The other options hold for any stream of the hub.

## Serving them

A client subscribes over a [WebSocket](websockets.md), or over HTTP as a stream of parts, which [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) both have. In a program, `Schema::execute_stream` returns the responses.
