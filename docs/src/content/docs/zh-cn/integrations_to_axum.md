---
title: Axum
---

通过 `route_service` 挂载 `graphql_turbo_axum::GraphQL`，即可同时处理 `GET` 和 `POST` 请求。若要保留 `GET` 给 GraphiQL 编辑器，请使用[快速开始](quickstart.md)中的 `post_service`。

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

## 监听器

为服务端接受的连接开启 `TCP_NODELAY`。`axum::serve` 默认不开启它：

```rust,no_run
# extern crate axum;
# extern crate tokio;
use axum::{Router, serve::ListenerExt};

# #[tokio::main]
# async fn main() -> std::io::Result<()> {
# let app = Router::new();
let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?.tap_io(|connection| {
    let _ = connection.set_nodelay(true);
});
axum::serve(listener, app).await
# }
```

如果不开启，系统可能会留住一次小的写入，直到客户端确认了前一次写入，这在 Linux 上大约需要 40 毫秒。受影响的是分多次发送的响应：[分部分的响应](http_requests.md#分部分的响应)、订阅，或通过 HTTP/2 发送的很大的正文，它可能要等待很多次。actix-web 会自己开启它。

## HTTP 请求中的数据

`GraphQL::request_data` 和 `GraphQLSubscription::request_data` 接受一个函数。它能看到正文之前的内容，例如请求头、URI 和某个层设置的扩展，并把数据放进请求或连接。Resolver 用 `Context::data` 取得它。`WebSocketOptions::on_connection_init` 返回的内容会加到连接的数据中，并代替相同类型的数据。后者需要特性 `ws`：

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
use graphql_turbo::{Data, Value, http::WebSocketOptions};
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
    .options(WebSocketOptions::default().on_connection_init(on_connection_init));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).request_data(token))
    .route_service("/ws", subscriptions);
```

对批量请求中的每个请求都会调用这个函数。它不能等待。如果要在数据库中查找会话，请使用一个层，把会话放进 HTTP 请求的扩展，再从那里取得它。axum 的中间件也可以在这些代码运行之前拒绝请求。

## 服务和处理函数

`GraphQL` 和 `GraphQLSubscription` 是服务。你自己的处理函数可以用提取器 `GraphQLRequest` 和 `GraphQLBatchRequest` 做同样的事，还可以做更多。[快速开始](quickstart.md)中有一个例子。如果服务已经够用，请优先使用服务：axum 会针对处理函数的类型重新编译它，而且是在你的服务端的 crate 中。

如果处理函数只是有自己的数据要交给 WebSocket，例如它等待得到的会话，可以由它启动 `GraphQLSubscription` 的连接，检查和选项与服务相同：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use axum::{extract::State, http::request::Parts, response::Response};
# use graphql_turbo::Data;
# use graphql_turbo_axum::GraphQLSubscription;
# struct Session;
# async fn session(_: &Parts) -> Result<Session, Response> { Ok(Session) }
async fn subscribe(
    State(subscriptions): State<GraphQLSubscription>,
    parts: Parts,
) -> Result<Response, Response> {
    let mut data = Data::default();
    data.insert(session(&parts).await?);
    Ok(subscriptions.start_with_data(parts, data).await)
}
```

## 选项

接受哪些请求、它们有哪些限制，以及响应得到什么状态和内容类型，见 [HTTP 请求](http_requests.md)。`RequestOptions` 可以改变这些。提取器从路由或路由器上的层 `graphql_turbo_axum::GraphQLOptions(options)` 取得它，服务则有一个方法：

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

## 压缩和层的顺序

本库既不压缩也不解压。如果请求带有 `Content-Encoding`，而处理函数前面没有任何东西解码它，请求会以状态 415 被拒绝。`RequestOptions` 的限制计算的是解压之后的字节，超过限制时就停止读取，因此很小的正文不会在内存中变得很大。

使用 `tower-http` 及其特性 `limit`、`decompression-gzip` 和 `compression-gzip`（或其他编码的特性）时，请求依次经过对所发送内容的限制、解压和处理函数，之后再压缩响应。在 `Router` 中，每一层都包在它之前的层外面：

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# extern crate tower_http;
# use axum::Router;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Schema, SimpleObject, http::RequestOptions};
# use graphql_turbo_axum::GraphQL;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
# let options = RequestOptions::default();
use tower_http::{
    compression::{
        CompressionLayer,
        predicate::{DefaultPredicate, NotForContentType, Predicate},
    },
    decompression::RequestDecompressionLayer,
    limit::RequestBodyLimitLayer,
};

// Streamed responses are not compressed.
let compress = DefaultPredicate::new().and(NotForContentType::const_new("multipart/mixed"));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options))
    .layer(CompressionLayer::new().compress_when(compress))
    .layer(RequestDecompressionLayer::new())
    .layer(RequestBodyLimitLayer::new(20 * 1024 * 1024));
```

axum 的 `DefaultBodyLimit` 不适用于这个处理函数或它的提取器。请在 `RequestOptions` 中设置限制，包括上传的限制：一个文件默认最多 256 MiB。

`CompressionLayer` 本身也会压缩 `multipart/mixed`，即流式响应的类型，上面的 `compress` 把它排除在外。如果需要压缩它们，请使用 `async-compression` 0.4.31 或更高版本。它在流等待时会发送已有的内容，而更旧的版本会留住一个部分，直到后面有更多部分。

## 订阅

通过 WebSocket 的订阅需要特性 `ws`：

```toml
[dependencies]
graphql-turbo-axum = { version = "2.0.0", features = ["ws"] }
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

协议、限制以及改变它们的 `WebSocketOptions` 见 [WebSocket](websockets.md)。默认只有同一主机的网页可以建立连接，见[其他网站的页面](websockets.md#其他网站的页面)。

`GraphQL` 也可以通过 HTTP 执行订阅。如果客户端在 `Accept` 头中优先选择 `multipart/mixed;boundary=graphql;subscriptionSpec=1.0` 而不是 JSON 类型，每个事件就作为响应的一个部分发送，结果在 `payload` 中：`{"payload":{"data":{"value":1}}}`。查询的响应只有一个这样的部分。这种响应的计时器见[分部分的响应](http_requests.md#分部分的响应)。
