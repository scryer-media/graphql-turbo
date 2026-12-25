# Actix-web

`graphql-turbo-actix-web`提供了`GraphQLRequest`提取器用于提取`GraphQL`请求，和`GraphQLResponse`用于输出`GraphQL`响应。

`GraphQLSubscription`用于创建一个支持 Web Socket 订阅的 Actor。

## 请求例子

你需要把 Schema 传入`actix_web::App`作为全局数据。

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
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

`http::RequestOptions` 可以更改这些请求头或关闭该检查，限制一个批次中请求的数量（默认 1,000），并设置上传的限制。用 `app_data` 注册它，不要包在 `web::Data` 里。如果没有注册它，则使用 `app_data` 中的 `MultipartOptions` 作为上传的限制。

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
| 400 | 请求体不是 JSON，或者文档无法解析。 |
| 422 | JSON 不是 GraphQL 请求，例如没有 `query`；或者文档、变量或操作名称与 schema 不符。 |
| 405、406、415 | 不支持请求的方法、`Accept` 请求头或内容类型。 |

响应始终是 GraphQL 响应，`extensions.code` 说明是哪一种错误。批次的状态码为 200，其中每个请求都有自己的结果，除非整个批次被拒绝。

内容类型由请求头 `Accept` 决定。写明 `application/graphql-response+json` 且不更偏好 `application/json` 的客户端会得到该类型；其它客户端在状态码为 200 时得到 `application/json`。只要客户端接受 `application/graphql-response+json`，包括使用 `*/*` 或没有该请求头的情况，错误就以该类型发送；只有不接受它的客户端才会得到 `application/json`。
`PERSISTED_QUERY_NOT_FOUND` 和 `PERSISTED_QUERY_NOT_SUPPORTED` 的状态码也是 200：它们不是失败，而是告诉客户端发送查询。


同时包含 `data` 和 `errors` 的响应有意使用状态码 200：GraphQL over HTTP 草案还为此提到了 294，但该状态码没有注册，而且草案自己的示例使用 200。

有些客户端把 200 以外的状态码都当作网络故障，不显示响应体中的错误。对于这些客户端，`RequestOptions::default().legacy_status(true)` 会在响应为 `application/json` 时，以状态码 200 回应每个能够读取的 GraphQL 请求。

## 订阅例子

通过 WebSocket 订阅需要启用 `ws` 特性：

```toml
[dependencies]
graphql-turbo-actix-web = { version = "8.0.0", features = ["ws"] }
```

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::GraphQLSubscription;
async fn index_ws(
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    req: HttpRequest,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    GraphQLSubscription::new(Schema::clone(&*schema)).start(&req, payload)
}
```

客户端有 3 秒时间初始化连接；`connection_init_timeout` 可以更改它。
