---
title: Actix-web
---

`graphql-turbo-actix-web`提供了`GraphQLRequest`提取器用于提取`GraphQL`请求，和`GraphQLResponse`用于输出`GraphQL`响应。

`GraphQLSubscription`是用于 Web Socket 订阅的处理器。

## 请求例子

你需要把 Schema 传入`actix_web::App`作为全局数据。

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::{GraphQLRequest, GraphQLResponse};
async fn index(
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}
```

## 接受哪些请求

`POST` 请求的内容类型必须是 `application/json` 或 `application/graphql-response+json`，启用 `multipart` 特性时也可以是 `multipart/form-data`。其它请求体会以状态码 415 拒绝，因为任何网页都能让浏览器带着用户的 cookie 发送它们。

multipart 请求和 `GET` 请求必须带有 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 请求头，否则以状态码 400 拒绝；网页只有在浏览器先询问过你的服务器之后才能发送这样的请求头。`GET` 请求也可以改用 JSON 内容类型。`GET` 请求只执行查询，变更会以状态码 405 回应。

`http::RequestOptions` 可以更改这些请求头或关闭该检查，限制一个批次中请求的数量（默认 1,000）和 JSON 的大小（默认 16 MiB），并设置上传的限制。用 `app_data` 注册它，不要包在 `web::Data` 里。如果没有注册它，则使用 `app_data` 中的 `MultipartOptions` 作为上传的限制。

```rust
# extern crate graphql_turbo;
# extern crate actix_web;
use actix_web::App;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_batch_size(10)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
let app = App::new().app_data(options);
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

Actix-web 只在它自己的提取器中解压，因此接受压缩请求的服务器需要一个中间件。下面的中间件需要 `actix-web` 的 `compress-gzip` 特性：

```rust,ignore
use actix_web::{
    App, Error, HttpMessage,
    body::MessageBody,
    dev::{Decompress, Payload, ServiceRequest, ServiceResponse},
    middleware::{Compress, Next, from_fn},
    web,
};
use graphql_turbo_actix_web::GraphQL;

async fn decompress(
    mut request: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let gzip = request
        .headers()
        .get("content-encoding")
        .is_some_and(|encoding| encoding == "gzip");
    if gzip {
        let body = request.take_payload();
        let body = Decompress::from_headers(body, request.headers()).limit(20 * 1024 * 1024);
        request.set_payload(Payload::Stream {
            payload: Box::pin(body),
        });
        request.headers_mut().remove("content-encoding");
    }
    next.call(request).await
}

let app = App::new()
    .app_data(options)
    .wrap(from_fn(decompress))
    .wrap(Compress::default())
    .service(web::resource("/").to(GraphQL::new(schema)));
```

请求依次经过带有限制的解压和处理程序，之后再压缩响应。如果没有 `limit`，每一块到达的数据都会在处理程序看到之前被完整解压。actix-web 的 `PayloadConfig` 对这个处理程序及其提取器不起作用。请在 `RequestOptions` 中设置限制，也包括上传的限制：单个文件默认最大 256 MiB。

`Compress` 也会压缩类型为 `multipart/mixed` 或 `text/event-stream` 的流式响应。为此请使用 `actix-http` 3.18.12 或更高版本：它会在流等待时发送已有的内容，而旧版本会扣留一个部分，直到有更多部分到来。

## 订阅例子

通过 WebSocket 订阅需要启用 `ws` 特性：

```toml
[dependencies]
graphql-turbo-actix-web = { version = "8.0.0", features = ["ws"] }
```

`GraphQLSubscription` 是用于所有连接的处理器。`request_data`（`GraphQL` 也有）把来自 HTTP 请求的数据放入每个连接或批次中的每个请求，解析器用 `Context::data` 取得它们：

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{App, HttpRequest, http::header::AUTHORIZATION, web};
use graphql_turbo_actix_web::{GraphQL, GraphQLSubscription};

struct Token(String);

fn token(request: &HttpRequest, data: &mut Data) {
    if let Some(Ok(value)) = request.headers().get(AUTHORIZATION).map(|value| value.to_str()) {
        data.insert(Token(value.to_owned()));
    }
}

let graphql = GraphQL::new(schema.clone()).request_data(token);
let subscriptions = GraphQLSubscription::new(schema).request_data(token);
let app = App::new()
    .route("/", web::post().to(graphql))
    .route("/ws", web::get().to(subscriptions));
```

自己编写的处理函数可以先等待别的内容，然后再开始连接：

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# struct Session;
# async fn session(_: &HttpRequest) -> actix_web::Result<Session> { Ok(Session) }
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::GraphQLSubscription;

async fn index_ws(
    subscriptions: web::Data<GraphQLSubscription>,
    request: HttpRequest,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    let mut data = Data::default();
    data.insert(session(&request).await?);
    subscriptions.start_with_data(&request, payload, data)
}
```

客户端有 3 秒时间初始化连接；`connection_init_timeout` 可以更改它。
