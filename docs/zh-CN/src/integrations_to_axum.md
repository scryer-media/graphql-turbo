# Axum

## 请求例子

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## 接受哪些请求

`POST` 请求的内容类型必须是 `application/json` 或 `application/graphql-response+json`，启用 `multipart` 特性时也可以是 `multipart/form-data`。其它请求体会以状态码 415 拒绝，因为任何网页都能让浏览器带着用户的 cookie 发送它们。

multipart 请求和 `GET` 请求必须带有 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 请求头，否则以状态码 400 拒绝；网页只有在浏览器先询问过你的服务器之后才能发送这样的请求头。`GET` 请求也可以改用 JSON 内容类型。`GET` 请求只执行查询，变更会以状态码 405 回应。

`http::RequestOptions` 可以更改这些请求头或关闭该检查，限制一个批次中请求的数量（默认 1,000），并设置上传的限制。`GraphQLRequest` 等提取器从 `axum::Extension(options)` 层获取这些选项。

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo::http::{MultipartOptions, RequestOptions};
use graphql_turbo_axum::GraphQL;
use axum::Router;

let options = RequestOptions::default()
    .max_batch_size(10)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options));
```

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
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```

客户端有 3 秒时间初始化连接；`connection_init_timeout` 可以更改它。
