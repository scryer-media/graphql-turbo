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

`origin_policy` changes this. It takes an `http::OriginPolicy`:

| Policy | Accepts |
| --- | --- |
| `OriginPolicy::same_host()` | Pages of the same host and port. The default. |
| `OriginPolicy::listed(["https://example.com"])` | Pages of these origins only, by scheme, host and port. |
| `OriginPolicy::any()` | All pages. For a server that does not go by cookies. |

Set a list if your pages are on another host or port than the server, or if a proxy in front of it changes `Host`. `X-Forwarded-Host` and headers like it do not count. A handler of your own that accepts the connection itself calls `OriginPolicy::check` before that.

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

`on_connection_init` receives the client's initialization payload. Resolvers can read the returned connection data through `Context::data`. An initialization error ends the connection. The server does not recheck the token on each event. If access depends on that token, end the resolver's stream when the token expires.

`on_ping` is called when a client of `graphql-transport-ws` sends a `ping`, and what it returns is the payload of the `pong`.

With `keepalive_timeout`, a connection of `graphql-transport-ws` from which nothing came for that long is closed. The older protocol sends a message to the client in that interval instead.

## Limits

Methods of `GraphQLSubscription`:

| Method | Default | When it is passed |
| --- | --- | --- |
| `connection_init_timeout` | 3 seconds | The connection is closed. |
| `max_operations` | 10,000 | The new operation is refused with an `error` of the code `TOO_MANY_OPERATIONS`. The others go on. |
| `max_operations_size` | 64 MiB | The same. It counts the requests of the operations that run. One alone is never refused for this. |
| `keepalive_timeout` | none | See above. |

`GraphQLSubscription` for axum also has `read_buffer_size`, which is 4 KiB: how much of a client is read at once, and what each open connection keeps for that. It is no limit for a message. In a handler of your own with `GraphQLWebSocket`, set `WebSocketUpgrade::read_buffer_size`, which is 128 KiB otherwise.

An operation of the client has an `id` of at most 1,024 bytes. A message has the limits `max_json_size` and `max_json_values` of a [request](limits.md#requests-over-http), and the operation those of the schema.

The operations of a connection also share two limits of the schema while they run. Neither refuses an operation or changes a response:

- [`limit_waiting`](limits.md#the-schema), 16,384 by default, is for the fields and items of all of them that wait at once. An operation can always have 16 that wait, or `limit_waiting` divided by `max_operations` if that is less, whatever the others do.
- [`limit_response_bytes`](limits.md#the-schema), 256 MiB by default, is for their responses that are not finished, together. Once these are as long, only the operation that got them there goes on until its response is sent or the client ends it. Then the others do.

An idle subscription has no part in either. What an operation has counted there is free again as soon as its response is there or it ends.

## Close codes

| `graphql-transport-ws` | `graphql-ws` | Cause |
| --- | --- | --- |
| 1009 | 1009 | A message has more values than allowed or, with actix-web, more bytes. |
| 1002 | — | `on_ping` returned an error. |
| 3008 | — | Nothing came for the `keepalive_timeout`. |
| 4400 | 1002 | The message is not one of the protocol, or the `id` in it is too long. |
| 4401 | 1011 | An operation came before the connection was accepted. |
| 4403 | `connection_error` | `on_connection_init` returned an error. |
| 4408 | `connection_error` | No `connection_init` came in time. |
| 4409 | — | There is an operation of this `id` already. |
| 4429 | `connection_error` | `connection_init` came twice. |

The older protocol has the message `connection_error` for some of these, with the reason in it, and the connection ends after that. An operation with an `id` that is in use takes the place of the other one there.
