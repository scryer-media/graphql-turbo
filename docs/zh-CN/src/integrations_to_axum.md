# Axum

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

客户端有 3 秒时间初始化连接；`connection_init_timeout` 可以更改它。
