---
title: 快速开始
---

用 axum 构建一个计算两数之和的服务。先在内存中执行查询，再通过 HTTP 发送同一条查询。这个模式也可以用于 [actix-web](integrations_to_actix_web.md)。

## 依赖

使用 Rust 1.97 或更高版本。依次执行 `cargo new sum-server` 和 `cd sum-server`。用下面的配置替换 `Cargo.toml` 中空的 `[dependencies]` 部分。

```toml
[dependencies]
axum = "0.8"
graphql-turbo = { version = "2.0.0", features = ["graphiql"] }
graphql-turbo-axum = "2.0.0"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
```

默认的 JSON 引擎是 `serde_json`。其他选项见 [Cargo 特性](features.md)。

## 编写模式

每个模式都需要一个查询根对象。这里用只有一个方法的结构体作为根对象。方法的文档注释会成为 GraphiQL 中的字段说明。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// Returns the sum of a and b
    fn add(&self, a: i32, b: i32) -> Result<i32> {
        a.checked_add(b).ok_or_else(|| Error::new("Sum out of range"))
    }
}
```

模式对外提供 `add(a: Int!, b: Int!): Int!`。两个参数都是非空类型，且没有[默认值](default_value.md)，因此必须提供。若结果超出 `i32` 范围，Resolver 通过 `checked_add` 返回错误。

## 执行查询

`Schema::new` 在构建时检查模式。用 `EmptyMutation` 和 `EmptySubscription` 表示未使用的根类型。在异步函数内即可测试模式，无需建立网络连接。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#
# struct Query;
# #[Object]
# impl Query {
#     fn add(&self, a: i32, b: i32) -> Result<i32> {
#         a.checked_add(b).ok_or_else(|| Error::new("Sum out of range"))
#     }
# }
# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ add(a: 1, b: 2) }").await;
assert_eq!(response.to_json(), br#"{"data":{"add":3}}"#);
# let over = schema.execute("{ add(a: 2147483647, b: 1) }").await;
# assert_eq!(over.errors[0].message, "Sum out of range");
# }
```

## 提供服务

用下面的完整程序替换 `src/main.rs`。

```rust,no_run
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# extern crate tokio;
use axum::{Router, response::Html, routing::get, serve::ListenerExt};
use graphql_turbo::{http::GraphiQLSource, *};
use graphql_turbo_axum::GraphQL;

struct Query;

#[Object]
impl Query {
    /// Returns the sum of a and b
    fn add(&self, a: i32, b: i32) -> Result<i32> {
        a.checked_add(b).ok_or_else(|| Error::new("Sum out of range"))
    }
}

async fn graphiql() -> Html<String> {
    Html(GraphiQLSource::build().finish())
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let app = Router::new().route("/", get(graphiql).post_service(GraphQL::new(schema)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?.tap_io(|connection| {
        let _ = connection.set_nodelay(true);
    });
    axum::serve(listener, app).await
}
```

执行 `cargo run` 启动服务。在浏览器中打开 `http://127.0.0.1:8000/` 使用 [GraphiQL](graphiql.md)，或者在另一个终端执行下面的命令。

```shell
curl 127.0.0.1:8000 --json '{ "query": "{ add(a: 1, b: 2) }" }'
```

响应为 `{"data":{"add":3}}`。两个客户端使用同一个 URL。`GET /` 加载编辑器，`POST /` 执行查询。

## 接下来

- [对象](define_simple_object.md)和其他类型
- [上下文](context.md)，用于数据库连接和请求的用户
- [错误](error_handling.md)
- [限制](limits.md)，在服务端面向互联网之前阅读
