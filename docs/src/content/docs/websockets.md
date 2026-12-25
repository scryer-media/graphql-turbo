---
title: WebSockets
---

[Subscriptions](subscription.md) go over a WebSocket, and queries and mutations can as well. This needs the feature `ws` of [axum](integrations_to_axum.md#subscriptions) or [actix-web](integrations_to_actix_web.md#subscriptions).

## Protocols

The client names the protocol in the header `Sec-WebSocket-Protocol`:

| Name | |
| --- | --- |
| `graphql-transport-ws` | The one of the library [graphql-ws](https://github.com/enisdenjo/graphql-ws). Use it for new clients. |
| `graphql-ws` | The older one of [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws). |

## The life of a connection

The client sends `connection_init` first, with a payload of its choice. `on_connection_init` gets it, and what it returns is the data of the connection, which a resolver finds with `Context::data`. If it returns an error, the connection is closed. A token that expires is not checked again: end the stream of the resolver when it does.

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

An operation of the client has an `id` of at most 1,024 bytes. A message has the limits `max_json_size` and `max_json_values` of a [request](limits.md#requests-over-http), and the operation those of the schema.

## Close codes

| `graphql-transport-ws` | `graphql-ws` | Cause |
| --- | --- | --- |
| 1009 | 1009 | A message has more values than allowed. |
| 1002 | — | `on_ping` returned an error. |
| 3008 | — | Nothing came for the `keepalive_timeout`. |
| 4400 | 1002 | The message is not one of the protocol, or the `id` in it is too long. |
| 4401 | 1011 | An operation came before the connection was accepted. |
| 4403 | `connection_error` | `on_connection_init` returned an error. |
| 4408 | `connection_error` | No `connection_init` came in time. |
| 4409 | — | There is an operation of this `id` already. |
| 4429 | `connection_error` | `connection_init` came twice. |

The older protocol has the message `connection_error` for some of these, with the reason in it, and the connection ends after that. An operation with an `id` that is in use takes the place of the other one there.
