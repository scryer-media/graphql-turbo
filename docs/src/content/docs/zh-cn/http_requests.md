---
title: HTTP 请求
---

[axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 集成都使用 `http::RequestOptions`。本页说明 GraphQL 端点的默认行为。

## 接受哪些请求

| 方法 | 操作的位置 | 默认要求 |
| --- | --- | --- |
| JSON `POST` | 请求体 | `application/json` 或 `application/graphql-response+json` |
| Multipart `POST` | 表单各部分 | `multipart/form-data`、`multipart` 特性和预检请求头 |
| `GET` | URL 参数 | 只允许查询。需要预检请求头或 JSON 内容类型。 |

`HEAD` 返回 405，除非用 `RequestOptions::default().allow_head(true)` 把它当作 `GET`：查询会被执行，回答的状态和头与 `GET` 相同，但没有正文。在 axum 中，`get` 路由也包含它。在 actix-web 中，路由需要 `web::head()`，或者用 `to` 把处理函数放在资源上。

发送 `GET` 请求时，请对所用参数进行百分号编码。`query` 和 `operationName` 使用字符串，`variables` 和 `extensions` 先编码为 JSON。通过 `GET` 提交变更会返回 405。请求内容类型不受支持时返回 415。

在浏览器策略允许的情况下，跨源 HTML 表单可以携带用户的 Cookie 提交请求，但无法设置自定义请求头。浏览器跨源发送自定义请求头需要 CORS 许可，因此要求这类请求头有助于防止[跨站请求伪造](https://developer.mozilla.org/en-US/docs/Web/Security/Attacks/CSRF)。应只允许受信任的来源发送携带凭据的请求。

默认情况下，集成接受非空的 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 请求头。检查失败时返回 400。请求头本身不能证明调用方的身份。

`also_preflight_headers` 添加一个你的客户端已经在发送的头，`only_preflight_headers` 替换这两个头。`preflight_check(false)` 关闭这项检查：通过 cookie 识别用户的服务端这时需要其他保护。

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .also_preflight_headers(["x-own-client"])
    .max_batch_size(10)
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
```

[限制](limits.md#通过-http-的请求)列出了可以限制的所有内容和默认值。

## 批量请求

发送 JSON 请求数组会得到响应数组。批次中的各个请求可以并发执行，变更也一样。有顺序要求的写入应放在[同一个变更](query_and_mutation.md)的顶层字段中，或等待上一个响应后再发送下一个请求。除非整个批次被拒绝，否则批量请求通常返回 200。设置 `allow_batch(false)` 可以拒绝所有批量请求。

整个批次被拒绝时，响应是一个带有 `errors` 的对象，而不是数组。此时 Apollo Client 的 `BatchHttpLink` 只会报告长度不一致，其错误中没有错误代码。请让它的 `batchMax`（默认 10）不大于 `max_batch_size`。

## 状态和内容类型

已完成的操作即使有字段失败也会返回 200。请检查响应体中的 `errors`。在执行前被拒绝或因超限而中止的请求可能返回其他状态码。

| 状态 | 何时 |
| --- | --- |
| 400 | 正文不是 JSON 或无法解码，或者文档无法解析。 |
| 422 | GraphQL 请求无效、找不到操作、变量无效、未通过校验或超出[模式限制](limits.md)。 |
| 405、406、415 | 不支持请求的方法、`Accept` 头、内容类型或压缩方式。 |
| 413 | JSON 或某个文件超过了限制，或者值、文件、部分或头过多。 |

集成拒绝请求时，响应体仍是 GraphQL 错误响应。即使状态码不是 200，也请读取 `errors[].extensions.code`。[错误码](error_codes.md)列出了各项库错误的状态码。

`PERSISTED_QUERY_NOT_FOUND` 和 `PERSISTED_QUERY_NOT_SUPPORTED` 的状态也是 200：它们不是失败，而是告诉客户端发送查询。[GraphQL over HTTP 规范](https://http-spec.graphql.org/September2026/#sec-Status-Codes)要求每个没有 `data` 的响应都使用 400 到 599 的状态。`persisted_query_status(true)` 以 422 回答，适用于会读取这类响应正文的客户端。

请求头 `Accept` 决定内容类型。写明 `application/graphql-response+json` 的客户端，如果没有更优先选择 `application/json`，就会得到前者；对于状态为 200 的响应，其他客户端都得到 `application/json`。错误会以 `application/graphql-response+json` 发送给每个接受它的客户端，包括使用 `*/*` 或没有这个头的客户端，只对其余的客户端使用 `application/json`。

两种类型都不接受的客户端，在执行任何内容之前就以状态 406 被拒绝。`accept_check(false)` 用于以其他类型（例如 `text/event-stream`）回答的处理函数。

同时有 `data` 和 `errors` 的响应使用状态 200。GraphQL over HTTP 的 2026 年 9 月版为它推荐 `294 Partial Success`，但这个状态没有注册，而且同一版的一个示例使用 200。`partial_success_status(true)` 在响应为 `application/graphql-response+json` 时以 294 回答，这样日志或代理不读取正文也能看到有内容失败。请先确认服务端与客户端之间的一切都把 294 当作成功。批量请求和分部分的响应仍使用 200。

有些客户端把 200 以外的任何状态都当作网络故障，不显示正文中的错误。对于它们，`RequestOptions::default().legacy_status(true)` 使每个能够读取的 GraphQL 请求在响应为 `application/json` 时都以状态 200 回答。

## 响应头

Resolver 用 [`Context::insert_http_header`](context.md#响应头) 设置头。`Cache-Control` 来自各字段的[缓存控制](cache_control.md)，对于带有错误的响应则是 `no-store`。

## 分部分的响应

客户端可以在 `Accept` 头中请求 `multipart/mixed` 响应。如果它比 JSON 类型更优先选择这种响应，就会得到它：

- 订阅的每个事件是一个部分。类型是 `multipart/mixed;boundary=graphql;subscriptionSpec=1.0`。
- 启用特性 `incremental-delivery` 后，查询和变更可以使用 `@defer` 和 `@stream`。先得到的内容是第一个部分，其余内容在后面的部分中发送。类型是 `multipart/mixed;incrementalSpec=v0.2`，Apollo Client 使用 `GraphQL17Alpha9Handler` 时会发送它。

客户端可以为它的所有操作同时写明这两种类型，顺序不限：查询和变更使用第二种，订阅使用第一种。如果用 `q` 给出不同的权重，请让第二种更高，否则带有 `@defer` 的查询会在一个事件中得到全部内容。

其他客户端都在一个响应中得到查询的全部内容，批量请求中的各个请求也一样。

使用 `@defer` 和 `@stream` 时，客户端取走一个部分之后，才会解析下一个部分。状态是 200，`Cache-Control` 是 `no-store`。被拒绝的请求，以及没有留下任何后续内容的请求，得到带有自己的状态和头的普通响应。响应头随第一个部分发送，因此 resolver 为后面的部分设置的头不会发送。在调用 `Schema::execute` 的处理函数中，这两个指令不起作用：请使用集成的 `GraphQL` 服务。

如果带有 `@stream` 的列表位于另一个带有 `@stream` 的列表的元素中，Apollo Client 4.3.12 会丢失元素。对于第一个部分中的对象，它会保留内层列表的元素；对于之后到达的对象，内层列表最终为空，而且没有错误。请把内层列表放进带有 `@defer` 的片段，例如 `... @defer { children @stream { id } }`，或者去掉它的 `@stream`。

客户端离开时，仍在运行的工作随之结束。对于不声不响离开的客户端，`RequestOptions::multipart_response` 接受 `MultipartResponseOptions`：

- 如果 30 秒没有发送任何内容，客户端会收到一个内容为 `{}` 的部分，并忽略它。服务端最迟在发送内容时发现客户端已经离开，因此没有内容可发送也没有客户端的操作会这样结束。`keepalive_interval` 设置其他间隔。服务端前面的代理保持连接的时间必须比这个间隔长。
- 如果客户端 30 秒没有接收发送给它的任何内容，操作就会结束，正文也随之结束，没有最后的边界。不时接收一部分的慢客户端会保留。这样的客户端停止接收后，最多 60 秒就会被发现。`write_timeout` 设置其他时间。服务器和系统为客户端缓存的内容算作已接收。

`None` 关闭其中任何一项。设置 `RequestOptions::shutdown` 后，订阅以及 `@defer` 和 `@stream` 留待以后发送的内容也会在[服务器停止时](websockets.md#服务器停止时)结束。使用 actix-web 时，还应[设置 `h1_allow_half_closed(false)`](integrations_to_actix_web.md#离开的客户端)。

## 压缩

本库既不压缩也不解压。如果请求带有 `Content-Encoding`，而处理函数前面没有任何东西解码它，请求会以状态 415 被拒绝。`RequestOptions` 的限制计算的是解压之后的字节，超过限制时就停止读取，因此很小的正文不会在内存中变得很大。集成的各页说明了相应的层。

## 自己的服务器

集成只转换各自服务器的类型。本章和 [WebSocket](websockets.md) 一章所说的一切都在 `graphql-turbo` 中，因此支持另一个服务器只需要一个转换类型的文件。

对于 HTTP，`http::IncomingRequest` 以 `RequestHead` 接收方法、查询字符串和请求头，接收运行任务和计时的 `Runtime`，并以流接收正文。只有请求头被接受时才读取正文。`respond` 读取并执行请求，然后返回状态、响应头和正文。如果客户端请求 `multipart/mixed`，正文就是一个流。只有客户端能够接收时才向这个流请求下一段，因为 `write_timeout` 以此计时。请在 `RequestHead` 中设置 HTTP 版本和 URI 的 authority：使用 HTTP/1 时，被拒绝的请求的剩余正文会被读取并丢弃，否则仍在发送的客户端会收不到回答：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::{StreamExt, stream},
    http::{IncomingRequest, RequestHead, RequestOptions, ResponseBody},
    runtime::Runtime,
    *,
};

struct Query;

#[Object]
impl Query {
    async fn add(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let head = RequestHead::new("POST", "", [("content-type", "application/json")]);
let body = || stream::iter([Ok(r#"{"query":"{ add(a: 1, b: 2) }"}"#.into())]).boxed();

let (options, runtime) = (RequestOptions::default(), Runtime::tokio());
let response = match IncomingRequest::new(&head, options, &runtime, body) {
    // 这个函数放入服务器的数据，正文中的每个 GraphQL 请求调用一次。
    Ok(request) => request.respond(schema, |_data| {}).await,
    Err(refusal) => Err(refusal),
};
let response = response.unwrap_or_else(|refusal| refusal.to_http());
assert_eq!(response.status(), 200);
let ResponseBody::Full(body) = response.into_body() else {
    panic!("the client asked for no stream");
};
assert_eq!(body, br#"{"data":{"add":3}}"#);
# }
```

对于 WebSocket，请为服务器的套接字实现 `http::WsTransport`：下一个帧、是否有空间放一条消息，以及发送消息。`WebSocketOptions::accept` 检查请求并选择协议，`WebSocketConnection::serve` 完成其余的工作，包括所有限制、计时器和关闭代码。`WsTransport` 的文档中有步骤和示例。

如果服务器提供消息的流和发送一条消息的方法，`http::MessageTransport` 可以把两者变成 `WsTransport`。这里使用的是通道：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::{StreamExt, stream},
    http::{
        AcceptedWebSocket, MessageTransport, RequestHead, WebSocketConnection, WebSocketOptions,
        WsClosed, WsFrame, WsMessage,
    },
    runtime::Runtime,
    *,
};
use tokio::sync::mpsc;

async fn serve(
    schema: impl Executor,
    accepted: AcceptedWebSocket,
    mut from_client: mpsc::Receiver<String>,
    to_client: mpsc::Sender<WsMessage>,
) {
    let texts = stream::poll_fn(move |cx| from_client.poll_recv(cx));
    let frames = texts.map(|text| WsFrame::Message(text.into()));
    let socket = MessageTransport::new(frames, to_client, |to_client, message| async move {
        to_client.send(message).await.map_err(|_| WsClosed)?;
        Ok(to_client)
    });
    WebSocketConnection::new(schema, accepted)
        .serve(socket, &Runtime::tokio())
        .await;
}

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
// 服务器对升级请求所做的处理。
let head = RequestHead::new("GET", "", [("sec-websocket-protocol", "graphql-transport-ws")]);
let accepted = WebSocketOptions::default().accept(&head).unwrap();
let (client, from_client) = mpsc::channel(1);
let (to_client, mut received) = mpsc::channel(1);
tokio::spawn(serve(schema, accepted, from_client, to_client));

client.send(r#"{"type":"connection_init"}"#.to_string()).await.unwrap();
let answer = received.recv().await.unwrap();
assert_eq!(answer.into_text().unwrap(), r#"{"type":"connection_ack"}"#);
# }
```

服务器会得到每一种 `WsMessage`：文本、ping、pong 和关闭帧，关闭帧是最后一个。请用 `WsFrame::Ping` 把客户端的 ping 帧告诉连接，用 `WsFrame::Alive` 告诉它其他表明客户端还在的情况。

函数返回时，消息就算已经发送。因此，只有当函数在客户端接收消息之后才返回，或者之后等待的内容很少时，`write_timeout` 才能限制客户端多久可以不接收任何内容：请让通道只容纳一条消息。长消息不会分成多个部分发送。如果服务器可以用多个帧发送一条消息，请实现 `WsTransport`。
