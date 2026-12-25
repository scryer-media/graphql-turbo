---
title: 快速开始
---

本页用 axum 创建一个服务端。使用 [actix-web](integrations_to_actix_web.md) 时只有最后一步不同。

## 依赖

```toml
[dependencies]
axum = "0.8"
graphql-turbo = { version = "8.0.0", features = ["graphiql"] }
graphql-turbo-axum = "8.0.0"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
```

JSON 由 `serde_json` 读写，也可以选择 `sonic-rs`。其他可以启用的内容见 [Cargo 特性](features.md)。

## 编写模式

模式有一个查询类型，也可以有变更类型和订阅类型。GraphQL 类型就是带有某个宏的 Rust 类型。`i32`、`f64`、`bool`、`String`、`Option<T>` 和 `Vec<T>` 对应 GraphQL 中相应的类型，更多类型见[标量](scalars.md)。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// Returns the sum of a and b
    async fn add(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}
```

类型的名称是 `Query`，注释是字段的描述。类型不是 `Option` 的参数是必需的。

## 执行查询

这个模式只有查询类型，所以另外两个的位置上是 `EmptyMutation` 和 `EmptySubscription`。如果这些类型不能组成有效的模式，`Schema::new` 会返回错误。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#
# struct Query;
# #[Object]
# impl Query {
#     async fn add(&self, a: i32, b: i32) -> i32 { a + b }
# }
# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ add(a: 10, b: 20) }").await;
assert_eq!(response.to_json(), br#"{"data":{"add":30}}"#);
# }
```

## 提供服务

```rust,no_run
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# extern crate tokio;
use axum::{Router, response::Html, routing::get};
use graphql_turbo::{http::GraphiQLSource, *};
use graphql_turbo_axum::GraphQL;
# struct Query;
# #[Object]
# impl Query {
#     async fn add(&self, a: i32, b: i32) -> i32 { a + b }
# }

async fn graphiql() -> Html<String> {
    Html(GraphiQLSource::build().finish())
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let app = Router::new().route("/", get(graphiql).post_service(GraphQL::new(schema)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?;
    axum::serve(listener, app).await
}
```

打开 `http://localhost:8000` 使用 [GraphiQL](graphiql.md)，或者发送一个请求：

```shell
curl localhost:8000 --json '{ "query": "{ add(a: 1, b: 2) }" }'
```

## 接下来

- [对象](define_simple_object.md)和其他类型
- [上下文](context.md)，用于数据库连接和请求的用户
- [错误](error_handling.md)
- [限制](limits.md)，在服务端面向互联网之前阅读
