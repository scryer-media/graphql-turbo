---
title: Axum
---

## 请求例子

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## HTTP 请求中的数据

`GraphQL::request_data` 和 `GraphQLSubscription::request_data` 接受一个函数。它可以读取请求体之前的内容，例如请求头、URI 以及某个层设置的扩展，并把数据放入请求或连接。解析器用 `Context::data` 取得这些数据。`on_connection_init` 返回的数据会加入连接的数据，类型相同时取而代之。后者需要 `ws` 特性：

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#     async fn user(&self, ctx: &Context<'_>) -> Option<String> {
#         ctx.data_opt::<Token>().map(|token| token.0.clone())
#     }
# }
# let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo::{Data, Value};
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};
use axum::{Router, http::{header::AUTHORIZATION, request::Parts}};

struct Token(String);

fn token(parts: &Parts, data: &mut Data) {
    let value = parts.headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    if let Some(token) = value.and_then(|value| value.strip_prefix("Bearer ")) {
        data.insert(Token(token.to_owned()));
    }
}

async fn on_connection_init(payload: Value) -> Result<Data> {
    let mut data = Data::default();
    if let Value::Object(payload) = payload
        && let Some(Value::String(token)) = payload.get("token")
    {
        data.insert(Token(token.to_string()));
    }
    Ok(data)
}

let subscriptions = GraphQLSubscription::new(schema.clone())
    .request_data(token)
    .on_connection_init(on_connection_init);
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).request_data(token))
    .route_service("/ws", subscriptions);
```

批次中的每个请求都会调用一次该函数。它不能等待。如果要从数据库查找会话，请使用一个层把会话放入 HTTP 请求的扩展，再从那里取出。axum 的中间件也可以在这一切运行之前拒绝请求。

## 服务和处理函数

请像上面那样使用 `GraphQL` 和 `GraphQLSubscription`。使用提取器 `GraphQLRequest` 和 `GraphQLProtocol` 自己编写处理函数也能做到，并且可以做得更多，但 axum 会为每个处理函数的类型重新编译代码。对于一个请求和订阅各有两条路由的服务器，最后一个 crate 的大小为

| 路由 | LLVM IR 行数 | 函数数量 | rustc 的指令数 |
| --- | ---: | ---: | ---: |
| 两个服务和两个处理函数 | 105,832 | 2,349 | 46.4 亿 |
| 四个服务，其中两个带有数据 | 80,037 | 1,799 | 33.9 亿 |

以上为 Apple M5 Max 上 rustc 1.97.1 的调试构建。每次修改服务器都会重新编译这个 crate。

## 接受哪些请求

`POST` 请求的内容类型必须是 `application/json` 或 `application/graphql-response+json`，启用 `multipart` 特性时也可以是 `multipart/form-data`。其它请求体会以状态码 415 拒绝，因为任何网页都能让浏览器带着用户的 cookie 发送它们。

multipart 请求和 `GET` 请求必须带有 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 请求头，否则以状态码 400 拒绝；网页只有在浏览器先询问过你的服务器之后才能发送这样的请求头。`GET` 请求也可以改用 JSON 内容类型。`GET` 请求只执行查询，变更会以状态码 405 回应。

`http::RequestOptions` 可以更改这些请求头或关闭该检查，限制一个批次中请求的数量（默认 1,000）和 JSON 的大小（默认 16 MiB），并设置上传的限制。`GraphQLRequest` 等提取器从 `graphql_turbo_axum::GraphQLOptions(options)` 层获取这些选项，这个层可以加在一个路由或整个路由器上。

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo::http::{MultipartOptions, RequestOptions};
use graphql_turbo_axum::GraphQL;
use axum::Router;

let options = RequestOptions::default()
    .max_batch_size(10)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options));
```

## 状态码和内容类型

已经执行的请求状态码为 200，即使其中一些字段失败。在执行之前就被拒绝的请求，对所有客户端使用相同的状态码：

| 状态码 | 情况 |
| --- | --- |
| 400 | 请求体不是 JSON 或无法解码，或者文档无法解析。 |
| 422 | JSON 不是 GraphQL 请求，例如没有 `query`；或者文档、变量或操作名称与 schema 不符。 |
| 405、406、415 | 不支持请求的方法、`Accept` 请求头、内容类型或压缩方式。 |
| 413 | JSON 或文件超过了限制。 |

响应始终是 GraphQL 响应，`extensions.code` 说明是哪一种错误。批次的状态码为 200，其中每个请求都有自己的结果，除非整个批次被拒绝。

`PERSISTED_QUERY_NOT_FOUND` 和 `PERSISTED_QUERY_NOT_SUPPORTED` 的状态码也是 200：它们不是失败，而是告诉客户端发送查询。

内容类型由请求头 `Accept` 决定。写明 `application/graphql-response+json` 且不更偏好 `application/json` 的客户端会得到该类型；其它客户端在状态码为 200 时得到 `application/json`。只要客户端接受 `application/graphql-response+json`，包括使用 `*/*` 或没有该请求头的情况，错误就以该类型发送；只有不接受它的客户端才会得到 `application/json`。

同时包含 `data` 和 `errors` 的响应有意使用状态码 200：GraphQL over HTTP 草案还为此提到了 294，但该状态码没有注册，而且草案自己的示例使用 200。

有些客户端把 200 以外的状态码都当作网络故障，不显示响应体中的错误。对于这些客户端，`RequestOptions::default().legacy_status(true)` 会在响应为 `application/json` 时，以状态码 200 回应每个能够读取的 GraphQL 请求。

## 压缩和各层的顺序

本库既不压缩也不解压。如果请求带有 `Content-Encoding`，而处理程序之前没有任何一层将它解码，则以状态码 415 拒绝。`RequestOptions` 的限制按解压后的字节计算，超过限制时立即停止读取，因此很小的请求体不会在内存中变得很大。

使用 `tower-http`（启用 `limit`、`decompression-gzip` 和 `compression-gzip`，或其他编码对应的特性）时，请求依次经过对传输大小的限制、解压和处理程序，之后再压缩响应。在 `Router` 中，每一层都包在它前面的各层之外：

```rust,ignore
use tower_http::{
    compression::{
        CompressionLayer,
        predicate::{DefaultPredicate, NotForContentType, Predicate},
    },
    decompression::RequestDecompressionLayer,
    limit::RequestBodyLimitLayer,
};

// 不压缩流式响应。
let compress = DefaultPredicate::new().and(NotForContentType::const_new("multipart/mixed"));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options))
    .layer(CompressionLayer::new().compress_when(compress))
    .layer(RequestDecompressionLayer::new())
    .layer(RequestBodyLimitLayer::new(20 * 1024 * 1024));
```

axum 的 `DefaultBodyLimit` 对这个处理程序及其提取器不起作用。请在 `RequestOptions` 中设置限制，也包括上传的限制：单个文件默认最大 256 MiB。

`CompressionLayer` 默认排除 `text/event-stream`，但不排除流式响应的类型 `multipart/mixed`。如果要压缩流式响应，请使用 `async-compression` 0.4.31 或更高版本：它会在流等待时发送已有的内容，而旧版本会扣留一个部分，直到有更多部分到来。

## 订阅例子

通过 WebSocket 订阅需要启用 `ws` 特性：

```toml
[dependencies]
graphql-turbo-axum = { version = "8.0.0", features = ["ws"] }
```

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```

客户端有 3 秒时间初始化连接；`connection_init_timeout` 可以更改它。此外还有 `on_connection_init`、`on_ping`、`keepalive_timeout`、`max_operations` 和 `max_operations_size`。
