---
title: WebSocket
---

WebSocket 可以传输[订阅](subscription.md)、查询和变更。请在 [axum 集成](integrations_to_axum.md#订阅)或 [actix-web 集成](integrations_to_actix_web.md#订阅)上启用 `ws` 特性。

## 协议

客户端在请求头 `Sec-WebSocket-Protocol` 中写明协议：

| 名称 | |
| --- | --- |
| `graphql-transport-ws` | 库 [graphql-ws](https://github.com/enisdenjo/graphql-ws) 的协议。新的客户端请使用它。 |
| `graphql-ws` | [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws) 的较旧的协议。 |

## 其他网站的页面

任何其他网站的页面建立连接时，浏览器都会带上用户的 Cookie，而且不会事先询问服务端。因此 `GraphQLSubscription` 会读取请求头 `Origin`，默认只接受与请求头 `Host` 的主机和端口相同的页面。其他页面在调用 `request_data` 之前就以状态 403 被拒绝。不发送 `Origin` 的客户端（大多数不是浏览器的客户端）会被接受。

`origin_policy` 可以更改这一点。它接受 `http::OriginPolicy`：

| 策略 | 接受 |
| --- | --- |
| `OriginPolicy::same_host()` | 主机和端口相同的页面。这是默认值。 |
| `OriginPolicy::listed(["https://example.com"])` | 只接受这些来源的页面，比较协议、主机和端口。 |
| `OriginPolicy::any()` | 所有页面。用于不依赖 Cookie 的服务端。 |

如果你的页面与服务端的主机或端口不同，或者前面的代理会更改 `Host`，请设置列表。`X-Forwarded-Host` 之类的请求头不起作用。自己接受连接的处理函数要在此之前调用 `OriginPolicy::check`。

## 连接的过程

<figure class="diagram">
<figcaption>graphql-transport-ws 上的一次有限订阅</figcaption>
<div class="endpoints"><span>客户端</span> <span>服务端</span></div>
<div class="wire"><span>客户端 · connection_init</span></div>
<div class="wire back"><span>服务端 · connection_ack</span></div>
<div class="wire"><span>客户端 · subscribe (id 1)</span></div>
<div class="wire back"><span>服务端 · next (id 1)</span></div>
<div class="wire back"><span>服务端 · next (id 1)</span></div>
<div class="wire back"><span>服务端 · complete (id 1)</span></div>
</figure>

收到 `connection_ack` 后再订阅。服务端用一条 `next` 消息发送每个结果。流结束时，`complete` 只结束这个操作。同一连接可以承载其他操作，每个操作使用不同的 ID。客户端也可以发送 `complete` 提前停止操作。

`on_connection_init` 接收客户端的初始化数据。Resolver 通过 `Context::data` 读取回调返回的连接数据。初始化失败时连接结束。服务端不会在每次事件到来时重新检查令牌。如果访问权限取决于该令牌，请在令牌到期时结束 Resolver 返回的流。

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

axum 的 `GraphQLSubscription` 还有 `read_buffer_size`，默认 4 KiB：一次从客户端读取多少，也是每个打开的连接为此保留的内存。它不限制消息的长度。在自己的处理函数中使用 `GraphQLWebSocket` 时，请设置 `WebSocketUpgrade::read_buffer_size`，否则它是 128 KiB。

客户端的操作的 `id` 最多 1,024 字节。消息的限制是[请求](limits.md#通过-http-的请求)的 `max_json_size` 和 `max_json_values`，操作的限制是模式的限制。

一个连接的所有操作在运行时还共用模式的两个限制。两者都不会拒绝操作，也不会改变响应：

- [`limit_waiting`](limits.md#模式)，默认 16,384，限制所有操作中同时等待的字段和列表项的总数。无论其他操作如何，每个操作始终可以有 16 个在等待；如果 `limit_waiting` 除以 `max_operations` 的结果更小，则以该结果为准。
- [`limit_response_bytes`](limits.md#模式)，默认 256 MiB，限制所有未完成响应的总长度。达到该长度后，只有使其达到该长度的操作继续运行，直到其响应发出或客户端结束该操作，然后其他操作继续。

空闲的订阅不占用这两个限制。操作的响应完成或操作结束后，它占用的部分立即释放。

## 关闭代码

| `graphql-transport-ws` | `graphql-ws` | 原因 |
| --- | --- | --- |
| 1009 | 1009 | 消息中的值超过了允许的数量；使用 actix-web 时，也可能是字节数超过了限制。 |
| 1002 | — | `on_ping` 返回了错误。 |
| 3008 | — | 在 `keepalive_timeout` 内没有收到任何内容。 |
| 4400 | 1002 | 消息不是协议中的消息，或者其中的 `id` 太长。 |
| 4401 | 1011 | 在连接被接受之前收到了操作。 |
| 4403 | `connection_error` | `on_connection_init` 返回了错误。 |
| 4408 | `connection_error` | 没有及时收到 `connection_init`。 |
| 4409 | — | 已经有使用这个 `id` 的操作。 |
| 4429 | `connection_error` | 收到了两次 `connection_init`。 |

对于其中一些情况，较旧的协议使用包含原因的消息 `connection_error`，之后连接结束。在较旧的协议中，如果操作的 `id` 正在使用，它会代替原来的操作。
