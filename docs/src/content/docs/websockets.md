---
title: WebSockets
---

Use a WebSocket for [subscriptions](subscription.md), queries or mutations. Enable the `ws` feature on the [axum integration](integrations_to_axum.md#subscriptions) or [actix-web integration](integrations_to_actix_web.md#subscriptions).

## Protocols

The client names the protocol in the header `Sec-WebSocket-Protocol`:

| Name | |
| --- | --- |
| `graphql-transport-ws` | The one of the library [graphql-ws](https://github.com/enisdenjo/graphql-ws). Use it for new clients. |
| `graphql-ws` | The older one of [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws). |

## Pages of other sites

A browser sends the cookies of a user with a connection that a page of any other site opens, and does not ask the server first. So `GraphQLSubscription` reads the header `Origin`, and by default only accepts a page of the host and port that the header `Host` of the request names. Any other page is refused with status 403, before `request_data` is called. A client that sends no `Origin`, as most that are no browser, is accepted.

`WebSocketOptions::origin_policy` changes this. It takes an `http::OriginPolicy`:

| Policy | Accepts |
| --- | --- |
| `OriginPolicy::same_host()` | Pages of the same host and port. The default. |
| `OriginPolicy::listed(["https://example.com"])` | Pages of these origins only, by scheme, host and port. |
| `OriginPolicy::any()` | All pages. For a server that does not go by cookies. |

Set a list if your pages are on another host or port than the server, or if a proxy in front of it changes `Host`. `X-Forwarded-Host` and headers like it do not count.

## The life of a connection

<figure class="diagram">
<figcaption>One finite subscription over graphql-transport-ws</figcaption>
<div class="endpoints"><span>Client</span> <span>Server</span></div>
<div class="wire"><span>Client · connection_init</span></div>
<div class="wire back"><span>Server · connection_ack</span></div>
<div class="wire"><span>Client · subscribe (id 1)</span></div>
<div class="wire back"><span>Server · next (id 1)</span></div>
<div class="wire back"><span>Server · next (id 1)</span></div>
<div class="wire back"><span>Server · complete (id 1)</span></div>
</figure>

Wait for `connection_ack` before subscribing. The server sends a `next` message for each result. When the stream ends, `complete` ends that operation. The connection can carry other operations, each with its own ID. A client can send `complete` to stop an operation early.

`on_connection_init` receives the client's initialization payload. Resolvers can read the returned connection data through `Context::data`. An initialization error ends the connection. The server does not recheck the token on each event. If access depends on that token, [end the connection](#connections-that-expire) when the token expires.

`on_ping` is called when a client sends a `ping` message, with either protocol, and what it returns is the payload of the `pong`. If it returns an error, the connection ends.

## Connections that expire

A `WebSocketHandle` in the data of a connection ends it. `close_after` sets the time that it has left, such as that of its token:

```rust
# extern crate graphql_turbo;
use std::time::Duration;

use graphql_turbo::{
    Data, Result, Value,
    http::{WebSocketHandle, WebSocketOptions},
};

# async fn time_left(_: &Value) -> Result<Duration> { Ok(Duration::from_secs(60)) }
let options = WebSocketOptions::default().on_connection_init(|payload| async move {
    let handle = WebSocketHandle::default();
    handle.close_after(time_left(&payload).await?);
    let mut data = Data::default();
    data.insert(handle);
    Ok(data)
});
```

When the time is over, all operations of the connection end, and it is closed with the code 4403. A copy of the handle is for the same connections. Keep one to call `close` when a user logs out, or `close_after` with another time when the client sends a new token, as in a mutation that finds the handle with `Context::data`. One handle can also be in the data of all connections of a user. What an operation has not sent yet is lost, so a mutation that ends its own connection uses `close_after` with a short time.

A client that takes nothing of what it is sent does not hold this up: its connection ends without a code.

## Clients that are gone

A client can be gone without a word, as when a phone loses its network. So the server asks each client every 30 seconds whether it is still there, and closes the connection with the code 3008 if nothing at all came from it until it asks the next time. The connection of such a client ends after 30 to 60 seconds. `keepalive_interval` sets another interval, and `None` turns this off.

With `graphql-transport-ws` the server sends a `ping` message, which clients of the protocol answer. With `graphql-ws` it sends a ping frame, which every WebSocket client answers by itself, and a `ka` message twice in each interval.

A proxy or a load balancer in front of the server closes a connection on which nothing was sent for some time. Set that time in it to more than the interval, or set a shorter interval.

When a network fails, a WebSocket client sees an error and not a close code. The library graphql-ws tries again by itself only after a close code, so a client that should come back after both, with Apollo Client as well, sets `shouldRetry`:

```js
new GraphQLWsLink(createClient({ url, shouldRetry: () => true }));
```

## Clients that take nothing

A client can also stay connected and take nothing of what it is sent. The connection ends when a message has waited for 30 seconds without the client taking any of it, and all of its operations end with it. A slow client that takes some of the message now and then stays, however long the whole message needs. When such a client stops, it is noticed after 60 seconds at most. `write_timeout` sets another time, and `None` turns this off.

This is also for the answers to ping frames. While the answer to one waits, nothing more of the client is read, so a client that only sends takes no more memory than one that does nothing.

## When the server stops

A server that stops gracefully waits for its requests over HTTP, and a subscription that a client takes [in parts](http_requests.md#responses-in-parts) may never end. axum does not wait for WebSockets, and actix-web waits for all of them until its `shutdown_timeout`. `Shutdown` ends both kinds first:

```rust,no_run
# extern crate axum;
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
use std::time::Duration;

use axum::{Router, serve::ListenerExt};
use graphql_turbo::http::{RequestOptions, Shutdown, WebSocketOptions};
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};

# #[tokio::main]
# async fn main() -> std::io::Result<()> {
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
# let stop = std::future::pending::<()>();
let shutdown = Shutdown::default();
let requests = GraphQL::new(schema.clone())
    .options(RequestOptions::default().shutdown(&shutdown));
let subscriptions = GraphQLSubscription::new(schema)
    .options(WebSocketOptions::default().shutdown(&shutdown));
let app = Router::new()
    .route_service("/", requests)
    .route_service("/ws", subscriptions);

let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?.tap_io(|connection| {
    let _ = connection.set_nodelay(true);
});
axum::serve(listener, app)
    .with_graceful_shutdown(async move {
        stop.await;
        shutdown.close(Duration::from_secs(10)).await;
    })
    .await
# }
```

From the call of `close` on, no new connection is accepted, which has the status 503, and no new operation, which has the code `SERVER_SHUTTING_DOWN`. The operations that run go on. A connection is closed with the code 1001 when it has none, and after the 10 seconds in any case. `close` is ready when all connections have ended.

The same holds for a client that takes the events of a subscription in parts. A new request of it has the status 503 and the same code, and is not executed. After the 10 seconds, a subscription that still runs gets a last part, and the body ends with its last boundary:

```json
{"payload":null,"errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}
```

With the feature `incremental-delivery`, the rest of a query with `@defer` or `@stream` has the same time. After it, the last part names everything that is missing, each with this error, and the body ends as it should:

```json
{"completed":[{"id":"0","errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}],"hasNext":false}
```

A new query of such a client is still answered, in one response with nothing left for later.

The operation of a client that takes nothing ends as well, and `close` does not wait for that client. The server itself may: axum waits until each connection is closed, so put a time limit on the whole if it has to stop. A request whose response comes whole is answered as always while the server stops.

With actix-web, stop the server after it:

```rust,ignore
let server = HttpServer::new(app).disable_signals().bind("127.0.0.1:8000")?.run();
let handle = server.handle();
actix_web::rt::spawn(async move {
    stop.await;
    shutdown.close(Duration::from_secs(10)).await;
    handle.stop(true).await;
});
server.await
```

## Limits

`http::WebSocketOptions` has the settings of connections, the same for both integrations. `GraphQLSubscription::options` takes them:

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use std::time::Duration;

use graphql_turbo::http::WebSocketOptions;
use graphql_turbo_axum::GraphQLSubscription;

let options = WebSocketOptions::default()
    .keepalive_interval(Duration::from_secs(15))
    .max_operations(50);
let subscriptions = GraphQLSubscription::new(schema).options(options);
```

| Method | Default | When it is passed |
| --- | --- | --- |
| `max_frame_size` | 1 MiB | The connection is closed. |
| `connection_init_timeout` | 3 seconds | The connection is closed. |
| `keepalive_interval` | 30 seconds | [See above](#clients-that-are-gone). |
| `write_timeout` | 30 seconds | [See above](#clients-that-take-nothing). |
| `max_operations` | 200 | The new operation is refused with an `error` of the code `TOO_MANY_OPERATIONS`. The others go on. |
| `max_operations_size` | 64 MiB | The same, with the code `OPERATIONS_TOO_LARGE`. It counts the requests of the operations that run, and a document that several of them share once. One alone is never refused for this. |

With [`LimitMode::SafeMax`](limits.md#the-safe-maximum) a connection has 10,000 operations of 256 MiB together, or what the options say of each if that is more. The mode is a `LimitMode` in the data of the connection, or else that of the schema. An executor of your own that is around a schema has to pass on its `Executor::limit_mode`.

An operation of the client has an `id` of at most 1,024 bytes. A message has the limits `max_json_size` and `max_json_values` of a [request](limits.md#requests-over-http), and the operation those of the schema.

The operations of a connection also share two limits of the schema while they run. Neither refuses an operation or changes a response:

- [`limit_waiting`](limits.md#the-schema), 2,048 by default, is for the fields and items of all of them that wait at once. An operation can always have 16 that wait, or `limit_waiting` divided by `max_operations` if that is less, whatever the others do. The 128 MiB that waiting objects take before others do with less are for all operations too.
- [`limit_response_bytes`](limits.md#the-schema), 64 MiB by default, is for their responses that are not finished, together. Once these are as long, only the operation that got them there goes on until its response is sent or the client ends it. Then the others do.

An event of a [shared subscription](subscription.md#one-event-for-many-subscribers) that is resolved for several subscribers has the limits of a request of its own, and no part in these. A connection starts one of them at a time. Meanwhile its operations resolve the other events that they are the first to ask for themselves, and share the limits as above. So with shared subscriptions a connection can have as much at once as these limits say, and one more request.

An idle subscription has no part in either. What an operation has counted there is free again as soon as its response is there or it ends.

### Many subscriptions with the same query

Subscriptions with the same query text share one parsed document and its plans while any of them runs, on all connections of a schema. This needs no setting, and nothing is kept when the last one ends. Send the values that differ as variables, so that the text stays the same: each subscription has its own variables. A subscription whose text no other one has needs several times as much memory.

### The size of a message

A client sends a message as one frame or as several. **A message that is sent as one frame has at most 1 MiB by default. A message of several frames can have `max_json_size`, which is 16 MiB.** A client that sends more in one frame is disconnected.

`max_frame_size` raises the limit of one frame. Set it to `max_json_size` if your clients send long messages, such as large variables, and do not split them. A frame says at its start how long it is, and a server makes place for all of it then. So with a higher limit a client takes that much address space for each of its connections without sending anything.

## Close codes

| `graphql-transport-ws` | `graphql-ws` | Cause |
| --- | --- | --- |
| 1001 | 1001 | [The server stops](#when-the-server-stops). |
| 1009 | 1009 | A message has more bytes or more values than allowed, or a frame has more bytes. |
| 1002 | `connection_error` | `on_ping` returned an error. |
| 3008 | 3008 | Nothing came from the client for the `keepalive_interval`. |
| 4400 | 1002 | The message is not one of the protocol, or the `id` in it is too long. |
| 4401 | 1011 | An operation came before the connection was accepted. |
| 4403 | `connection_error` | `on_connection_init` returned an error. |
| 4403 | 4403 | The time of the connection [is over](#connections-that-expire), or the server ended it. |
| 4408 | `connection_error` | No `connection_init` came in time. |
| 4409 | — | There is an operation of this `id` already. |
| 4429 | `connection_error` | `connection_init` came twice. |

The older protocol has the message `connection_error` for some of these, with the reason in it, and the connection ends after that. An operation with an `id` that is in use takes the place of the other one there.

A client that takes nothing for the `write_timeout` gets no code: no close frame can pass the message that waits.

## Differences between the servers

A connection behaves the same with axum and actix-web. Only `WebSocketOptions::read_buffer_size` is for axum alone, as the WebSocket library of actix-web has no such setting. It is 4 KiB: how much of a client is read at once, and what each open connection keeps for that. It is no limit for a message.

With axum, a WebSocket can also be a stream of an HTTP/2 connection, beside other requests on it. Turn on the feature `http2` of `axum`, and `axum::serve` tells the clients that they can do this. The request has the method `CONNECT` then, so a route needs `route_service`, or `any` for a handler of your own, and not `get`. actix-web takes a WebSocket over HTTP/1.1 only.

When a client takes nothing for the `write_timeout`, axum closes its TCP connection. actix-web only looks at a connection again when the client takes something, so there the operations end and the TCP connection stays until the client or the system ends it, with at most about 512 KiB that wait.

A message of more than 16 KiB goes out in several frames. So a connection of a `GraphQLSubscription` keeps little of a long message, in either direction: less than 64 KiB once it is out.

For a server without an integration, see [a server of your own](http_requests.md#a-server-of-your-own).
