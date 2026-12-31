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

`WebSocketOptions::origin_policy` 可以更改这一点。它接受 `http::OriginPolicy`：

| 策略 | 接受 |
| --- | --- |
| `OriginPolicy::same_host()` | 主机和端口相同的页面。这是默认值。 |
| `OriginPolicy::listed(["https://example.com"])` | 只接受这些来源的页面，比较协议、主机和端口。 |
| `OriginPolicy::any()` | 所有页面。用于不依赖 Cookie 的服务端。 |

如果你的页面与服务端的主机或端口不同，或者前面的代理会更改 `Host`，请设置列表。`X-Forwarded-Host` 之类的请求头不起作用。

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

`on_connection_init` 接收客户端的初始化数据。Resolver 通过 `Context::data` 读取回调返回的连接数据。初始化失败时连接结束。服务端不会在每次事件到来时重新检查令牌。如果访问权限取决于该令牌，请在令牌到期时[结束连接](#会到期的连接)。

无论使用哪种协议，客户端发送 `ping` 消息时都会调用 `on_ping`，它返回的是 `pong` 的内容。如果它返回错误，连接会结束。

## 会到期的连接

连接数据中的 `WebSocketHandle` 可以结束连接。`close_after` 设置它剩下的时间，例如令牌的剩余时间：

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

时间一到，连接的所有操作都会结束，连接以代码 4403 关闭。句柄的副本对应相同的连接。请保留一个副本，在用户退出登录时调用 `close`，或者在客户端发送新令牌时用另一个时间调用 `close_after`，例如在通过 `Context::data` 找到句柄的变更中。一个句柄也可以放在一个用户的所有连接的数据中。操作尚未发送的内容会丢失，因此要结束自身连接的变更应使用时间很短的 `close_after`。

不接收内容的客户端不会拖延这个过程：它的连接结束时没有代码。

## 已经离开的客户端

客户端可能不声不响地离开，例如手机失去网络。因此服务端每 30 秒询问一次客户端是否还在。如果直到下一次询问都没有收到任何内容，就以代码 3008 关闭连接。这样的客户端的连接在 30 到 60 秒后结束。`keepalive_interval` 设置其他间隔，`None` 关闭这项检查。

使用 `graphql-transport-ws` 时，服务端发送 `ping` 消息，该协议的客户端会回答。使用 `graphql-ws` 时，它发送 ping 帧，所有 WebSocket 客户端都会自动回答；另外每个间隔发送两次 `ka` 消息。

如果连接在一段时间内没有发送任何内容，服务端前面的代理或负载均衡器会关闭它。请把那里的这段时间设置得比这个间隔长，或者设置更短的间隔。

网络中断时，WebSocket 客户端看到的是错误，而不是关闭代码。库 graphql-ws 只有在收到关闭代码后才会自动重试，因此两种情况下都应该重新连接的客户端（包括使用 Apollo Client 时）需要设置 `shouldRetry`：

```js
new GraphQLWsLink(createClient({ url, shouldRetry: () => true }));
```

## 不接收内容的客户端

客户端也可能保持连接，却不接收发送给它的内容。如果一条消息等待了 30 秒，而客户端没有接收其中任何内容，连接就会结束，其所有操作也随之结束。不时接收一部分的慢客户端会保留，无论整条消息需要多长时间。这样的客户端停止接收后，最多 60 秒就会被发现。`write_timeout` 设置其他时间，`None` 关闭这项检查。

这也适用于对 ping 帧的回答。只要有一个回答还在等待，服务端就不再读取该客户端的任何内容，因此只发送而不接收的客户端占用的内存不会多于什么都不做的客户端。

## 服务器停止时

正常停止的服务器会等待通过 HTTP 的请求，而客户端[分部分](http_requests.md#分部分的响应)接收的订阅可能永远不会结束。axum 不会等待 WebSocket，而 actix-web 会等待所有这些连接，直到其 `shutdown_timeout`。`Shutdown` 先结束这两种连接：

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

调用 `close` 之后，不再接受新的连接（状态 503），也不再接受新的操作（错误码 `SERVER_SHUTTING_DOWN`）。正在运行的操作继续运行。连接没有操作时以代码 1001 关闭，10 秒后则无论如何都会关闭。所有连接都结束后，`close` 完成。

分部分接收订阅事件的客户端也是如此。它的新请求得到状态 503 和相同的错误码，并且不会执行。10 秒后，仍在运行的订阅会收到最后一个部分，正文以最后的边界结束：

```json
{"payload":null,"errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}
```

启用特性 `incremental-delivery` 后，带有 `@defer` 或 `@stream` 的查询的其余内容也有同样的时间。之后，最后一个部分列出所有缺少的内容，每一项都带有此错误，正文正常结束：

```json
{"completed":[{"id":"0","errors":[{"message":"The server is shutting down","extensions":{"code":"SERVER_SHUTTING_DOWN"}}]}],"hasNext":false}
```

这类客户端的新查询仍会得到回答：全部内容在一个响应中，不留下任何后续内容。

客户端不接收任何内容时，其操作同样会结束，`close` 也不会等待该客户端。但服务器本身可能会等待：axum 会等到每个连接都关闭，因此如果它必须停止，请为整个过程设置时间限制。服务器停止期间，一次发送完整响应的请求照常得到回答。

使用 actix-web 时，请在这之后停止服务器：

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

## 限制

`http::WebSocketOptions` 包含连接的设置，两个集成都相同。`GraphQLSubscription::options` 接受它：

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

| 方法 | 默认值 | 超过时 |
| --- | --- | --- |
| `max_frame_size` | 1 MiB | 连接关闭。 |
| `connection_init_timeout` | 3 秒 | 连接关闭。 |
| `keepalive_interval` | 30 秒 | [见上文](#已经离开的客户端)。 |
| `write_timeout` | 30 秒 | [见上文](#不接收内容的客户端)。 |
| `max_operations` | 200 | 新的操作以错误码为 `TOO_MANY_OPERATIONS` 的 `error` 拒绝，其他操作继续。 |
| `max_operations_size` | 64 MiB | 同上，错误码为 `OPERATIONS_TOO_LARGE`。它计算正在运行的操作的请求，多个操作共用的文档只计一次。单独一个操作不会因此被拒绝。 |

使用 [`LimitMode::SafeMax`](limits.md#安全上限) 时，一个连接可以有 10,000 个操作，合计 256 MiB；如果选项中某一项设置得更大，则以它为准。这个模式是连接的数据中的 `LimitMode`，没有时是 schema 的 `LimitMode`。如果你自己的执行器包装了一个 schema，它必须转发 `Executor::limit_mode`。

客户端的操作的 `id` 最多 1,024 字节。消息的限制是[请求](limits.md#通过-http-的请求)的 `max_json_size` 和 `max_json_values`，操作的限制是模式的限制。

一个连接的所有操作在运行时还共用模式的两个限制。两者都不会拒绝操作，也不会改变响应：

- [`limit_waiting`](limits.md#模式)，默认 2,048，限制所有操作中同时等待的字段和列表项的总数。无论其他操作如何，每个操作始终可以有 16 个在等待；如果 `limit_waiting` 除以 `max_operations` 的结果更小，则以该结果为准。等待中的对象可占用的 128 MiB 内存同样由所有操作共用。
- [`limit_response_bytes`](limits.md#模式)，默认 64 MiB，限制所有未完成响应的总长度。达到该长度后，只有使其达到该长度的操作继续运行，直到其响应发出或客户端结束该操作，然后其他操作继续。

空闲的订阅不占用这两个限制。操作的响应完成或操作结束后，它占用的部分立即释放。

### 许多查询相同的订阅

查询文本相同的订阅，只要其中任何一个还在运行，就在模式的所有连接上共用一份解析后的文档及其执行计划。这不需要任何设置，最后一个订阅结束后也不保留任何内容。请把不同的值作为变量发送，使文本保持不变：每个订阅都有自己的变量。如果没有其他订阅使用相同的文本，一个订阅需要的内存是共用时的数倍。

### 消息的大小

客户端用一个或多个帧发送一条消息。**默认情况下，用一个帧发送的消息最多 1 MiB。用多个帧发送的消息最多可以有 `max_json_size`，即 16 MiB。** 如果客户端在一个帧中发送更多内容，连接会断开。

`max_frame_size` 提高单个帧的限制。如果你的客户端发送很长的消息（例如很大的变量）而不拆分它们，请把它设置为 `max_json_size`。帧在开头说明自己的长度，服务端此时就为整个帧预留空间。因此限制越高，客户端不发送任何内容就能在每个连接上占用的地址空间越多。

## 关闭代码

| `graphql-transport-ws` | `graphql-ws` | 原因 |
| --- | --- | --- |
| 1001 | 1001 | [服务器停止](#服务器停止时)。 |
| 1009 | 1009 | 消息的字节或值超过了允许的数量，或者帧的字节超过了限制。 |
| 1002 | `connection_error` | `on_ping` 返回了错误。 |
| 3008 | 3008 | 在 `keepalive_interval` 内没有从客户端收到任何内容。 |
| 4400 | 1002 | 消息不是协议中的消息，或者其中的 `id` 太长。 |
| 4401 | 1011 | 在连接被接受之前收到了操作。 |
| 4403 | `connection_error` | `on_connection_init` 返回了错误。 |
| 4403 | 4403 | 连接的时间[已到](#会到期的连接)，或者服务端结束了它。 |
| 4408 | `connection_error` | 没有及时收到 `connection_init`。 |
| 4409 | — | 已经有使用这个 `id` 的操作。 |
| 4429 | `connection_error` | 收到了两次 `connection_init`。 |

对于其中一些情况，较旧的协议使用包含原因的消息 `connection_error`，之后连接结束。在较旧的协议中，如果操作的 `id` 正在使用，它会代替原来的操作。

如果客户端在 `write_timeout` 内没有接收任何内容，它不会收到代码：关闭帧不能越过正在等待的消息。

## 服务器之间的区别

使用 axum 和 actix-web 时，连接的行为相同。只有 `WebSocketOptions::read_buffer_size` 仅用于 axum，因为 actix-web 的 WebSocket 库没有这项设置。它是 4 KiB：一次从客户端读取多少，也是每个打开的连接为此保留的内存。它不限制消息的长度。

使用 axum 时，WebSocket 也可以是 HTTP/2 连接中的一个流，与该连接上的其他请求并存。启用 `axum` 的特性 `http2` 后，`axum::serve` 会告诉客户端可以这样做。这时请求的方法是 `CONNECT`，因此路由需要使用 `route_service`，自己的处理函数则使用 `any`，而不是 `get`。actix-web 只接受通过 HTTP/1.1 建立的 WebSocket。

如果客户端在 `write_timeout` 内没有接收任何内容，axum 会关闭它的 TCP 连接。actix-web 只有在客户端接收内容时才会再次查看连接，因此在那里操作会结束，而 TCP 连接会保留到客户端或系统结束它为止，其中最多约有 512 KiB 在等待。

超过 16 KiB 的消息用多个帧发送。因此，`GraphQLSubscription` 的连接在长消息（无论哪个方向）发送完之后只保留很少的内存：少于 64 KiB。

没有集成的服务器见[自己的服务器](http_requests.md#自己的服务器)。
