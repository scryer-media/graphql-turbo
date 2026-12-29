---
title: Actix-web
---

将 `graphql_turbo_actix_web::GraphQL` 注册为资源的处理函数。它持有可克隆的模式。下面的示例在 `/` 提供 GraphQL 服务。

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{App, web};
use graphql_turbo_actix_web::GraphQL;

let app = App::new().service(web::resource("/").to(GraphQL::new(schema)));
```

如需自定义处理函数，将模式作为 `web::Data` 注册到 `App`，以便在处理函数中提取。

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::web;
use graphql_turbo_actix_web::{GraphQLRequest, GraphQLResponse};

async fn index(
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}
```

## 选项

接受哪些请求、它们有哪些限制，以及响应得到什么状态和内容类型，见 [HTTP 请求](http_requests.md)。`RequestOptions` 可以改变这些。用 `app_data` 注册它，外面不要包 `web::Data`。`GraphQL::options` 为单个处理函数设置它们，并优先于应用的设置。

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

## 压缩和层的顺序

本库既不压缩也不解压。如果请求带有 `Content-Encoding`，而处理函数前面没有任何东西解码它，请求会以状态 415 被拒绝。`RequestOptions` 的限制计算的是解压之后的字节，超过限制时就停止读取，因此很小的正文不会在内存中变得很大。

actix-web 只在它自己的提取器中解压，因此接受压缩请求的服务端需要一个中间件。下面的中间件需要 `actix-web` 的特性 `compress-gzip`：

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Schema, SimpleObject, http::RequestOptions};
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
# let options = RequestOptions::default();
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

请求先经过带有限制的解压，再到处理函数，之后再压缩响应。如果没有 `limit`，收到的每一块都会在处理函数看到它之前完整解压。actix-web 的 `PayloadConfig` 不适用于这个处理函数或它的提取器。请在 `RequestOptions` 中设置限制，包括上传的限制：一个文件默认最多 256 MiB。

`Compress` 也会压缩流式响应，即 `multipart/mixed`。为此请使用 `actix-http` 3.18.12 或更高版本。它在流等待时会发送已有的内容，而更旧的版本会留住一个部分，直到后面有更多部分。

## 被拒绝的请求

请求可能在请求体到达之前就被拒绝，例如请求体过长。此时 actix-web 会发送响应，并在 `HttpServer::client_disconnect_timeout` 的时间内（默认 1 秒）继续读取，然后关闭连接。如果客户端发送剩余内容的时间更长，它看到的可能是断开的连接，而不是响应。如果客户端通过慢速连接发送大的请求体，请设置更长的时间。

直接用 `actix-http` 的 `HttpService::build()` 构建的服务器，在不设置 `client_disconnect_timeout` 时没有这段时间。它不会继续读取，仍在发送的客户端都可能收不到响应。

## 订阅

通过 WebSocket 的订阅需要特性 `ws`：

```toml
[dependencies]
graphql-turbo-actix-web = { version = "2.0.0", features = ["ws"] }
```

`GraphQLSubscription` 是处理所有连接的处理函数。`request_data`（`GraphQL` 也有）把来自 HTTP 请求的数据放进每个连接，或者批量请求中的每个请求，Resolver 用 `Context::data` 取得它：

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

你自己的处理函数可以先等待某些内容，然后再开始连接：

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

协议、限制以及改变它们的 `WebSocketOptions` 见 [WebSocket](websockets.md)。默认只有同一主机的网页可以建立连接，见[其他网站的页面](websockets.md#其他网站的页面)。

`GraphQL` 也可以通过 HTTP 执行订阅。如果客户端在 `Accept` 头中优先选择 `multipart/mixed;boundary=graphql;subscriptionSpec=1.0` 而不是 JSON 类型，每个事件就作为响应的一个部分发送，结果在 `payload` 中：`{"payload":{"data":{"value":1}}}`。查询的响应只有一个这样的部分。这种响应的计时器见[分部分的响应](http_requests.md#分部分的响应)。

## 离开的客户端

发送分部分响应的服务器应当设置 `h1_allow_half_closed(false)`：

```rust,no_run
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use actix_web::{web, App, HttpServer};
use graphql_turbo_actix_web::GraphQL;

# async fn serve() -> std::io::Result<()> {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
HttpServer::new(move || {
    App::new().service(web::resource("/graphql").to(GraphQL::new(schema.clone())))
})
.h1_allow_half_closed(false)
.bind("127.0.0.1:8000")?
.run()
.await
# }
```

默认情况下，actix-web 认为关闭连接的客户端只是发送完了最后一个请求，仍在读取。于是操作继续运行，直到服务器向该连接写入并失败。设置为 `false` 时，客户端一离开操作就结束。

没有这项设置时，30 秒没有其他内容就会发送的那个部分限制了这需要多久。`MultipartResponseOptions::keepalive_interval` 可以设置更短的间隔。这是 `HttpServer` 的设置，因此集成无法替你完成。它只用于 HTTP/1。

使用 HTTP/2 时，actix-web 只有在向客户端发送内容时才会发现它已经离开。因此订阅或分部分的响应会在发送下一个部分时结束，最迟是 30 秒没有其他内容时发送的那个部分。只有一个响应的查询会运行到结束。

## HTTP/2

本集成不会开启 actix-web 的 `http2` 特性。如果你开启它，actix-web 会用 `h2` 0.3 提供 HTTP/2，而该版本有安全公告 [RUSTSEC-2026-0258](https://rustsec.org/advisories/RUSTSEC-2026-0258)，并且没有修复它的发布：修复在 `h2` 0.4.16 中。在 actix-web 使用该版本之前，请让 actix-web 提供 HTTP/1，并由它前面的代理与客户端使用 HTTP/2。
