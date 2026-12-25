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

两者都由请求头 `Accept` 决定。写明 `application/graphql-response+json` 的客户端会得到该类型；如果请求在执行之前就被拒绝，例如语法错误、未知字段或变量错误，状态码为 400。其它客户端得到 `application/json`，此类请求的状态码为 200。已经执行的请求在两种类型下状态码都是 200，即使其中一些字段失败。两种类型都不接受的客户端会以状态码 406 拒绝。

根本不是 GraphQL 请求的内容，在两种类型下都使用该错误自己的状态码，例如请求体不是 JSON 时为 400。响应是包含该错误的 GraphQL 响应，`extensions.code` 说明是哪一种错误。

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
