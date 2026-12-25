---
title: WebSocket
---

[订阅](subscription.md)通过 WebSocket 传输，查询和变更也可以。这需要 [axum](integrations_to_axum.md#订阅) 或 [actix-web](integrations_to_actix_web.md#订阅) 的特性 `ws`。

## 协议

客户端在请求头 `Sec-WebSocket-Protocol` 中写明协议：

| 名称 | |
| --- | --- |
| `graphql-transport-ws` | 库 [graphql-ws](https://github.com/enisdenjo/graphql-ws) 的协议。新的客户端请使用它。 |
| `graphql-ws` | [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws) 的较旧的协议。 |

## 连接的过程

客户端首先发送 `connection_init`，其中的内容由它决定。`on_connection_init` 得到这些内容，它返回的就是连接的数据，Resolver 用 `Context::data` 取得。如果它返回错误，连接就会关闭。会过期的令牌不会再次检查：请在它过期时结束 Resolver 的流。

`graphql-transport-ws` 的客户端发送 `ping` 时会调用 `on_ping`，它返回的是 `pong` 的内容。

设置 `keepalive_timeout` 后，如果 `graphql-transport-ws` 的连接在这段时间内没有收到任何内容，就会关闭。较旧的协议则按这个间隔向客户端发送消息。

## 限制

`GraphQLSubscription` 的方法：

| 方法 | 默认值 | 超过时 |
| --- | --- | --- |
| `connection_init_timeout` | 3 秒 | 连接关闭。 |
| `max_operations` | 10,000 | 新的操作以错误码为 `TOO_MANY_OPERATIONS` 的 `error` 拒绝，其他操作继续。 |
| `max_operations_size` | 64 MiB | 同上。它计算正在运行的操作的请求。单独一个操作不会因此被拒绝。 |
| `keepalive_timeout` | 无 | 见上文。 |

客户端的操作的 `id` 最多 1,024 字节。消息的限制是[请求](limits.md#通过-http-的请求)的 `max_json_size` 和 `max_json_values`，操作的限制是模式的限制。

## 关闭代码

| `graphql-transport-ws` | `graphql-ws` | 原因 |
| --- | --- | --- |
| 1009 | 1009 | 消息中的值超过了允许的数量。 |
| 1002 | — | `on_ping` 返回了错误。 |
| 3008 | — | 在 `keepalive_timeout` 内没有收到任何内容。 |
| 4400 | 1002 | 消息不是协议中的消息，或者其中的 `id` 太长。 |
| 4401 | 1011 | 在连接被接受之前收到了操作。 |
| 4403 | `connection_error` | `on_connection_init` 返回了错误。 |
| 4408 | `connection_error` | 没有及时收到 `connection_init`。 |
| 4409 | — | 已经有使用这个 `id` 的操作。 |
| 4429 | `connection_error` | 收到了两次 `connection_init`。 |

对于其中一些情况，较旧的协议使用包含原因的消息 `connection_error`，之后连接结束。在较旧的协议中，如果操作的 `id` 正在使用，它会代替原来的操作。
