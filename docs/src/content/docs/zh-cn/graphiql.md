---
title: GraphiQL
---

启用 `graphiql` 特性，使用 `http::GraphiQLSource` 提供 [GraphiQL](https://github.com/graphql/graphiql) 浏览器编辑器。示例在 `/graphiql` 提供编辑器，把 HTTP 操作发送到 `/graphql`，并连接 `/ws` 进行订阅。WebSocket 路由需要启用 `graphql-turbo-axum` 的 `ws` 特性。

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
use axum::{Router, response::Html, routing::get};
use graphql_turbo::http::GraphiQLSource;
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};

async fn graphiql() -> Html<String> {
    Html(
        GraphiQLSource::build()
            .endpoint("/graphql")
            .subscription_endpoint("/ws")
            .title("Orders")
            .finish(),
    )
}

let schema = Schema::new(Query::default(), EmptyMutation, EmptySubscription).unwrap();
let app: Router = Router::new()
    .route("/graphiql", get(graphiql))
    .route_service("/graphql", GraphQL::new(schema.clone()))
    .route_service("/ws", GraphQLSubscription::new(schema));
```

| 方法 | |
| --- | --- |
| `endpoint` | 请求发往哪里。默认是页面的地址。 |
| `subscription_endpoint` | 订阅发往哪里。 |
| `header` | 每个请求的一个头。 |
| `ws_connection_param` | `connection_init` 的内容中的一个成员。 |
| `credentials` | 浏览器是否发送 cookie：默认的 `Credentials::SameOrigin`，或者 `Include`、`Omit`。 |
| `title` | 页面的标题。 |
| `version` | GraphiQL 的版本。 |

页面从 `esm.sh` 加载脚本，因此浏览器必须能够访问它，服务端的 `Content-Security-Policy` 也必须允许它。`assets_url` 指定另一个响应相同路径（例如 `/graphiql@5.2.2/dist/style.css`）的服务器：`esm.sh` 的镜像，或者您自己的服务器。它也可以是同一服务器上的路径，例如 `/assets`。

`nonce` 设置页面的脚本和样式的 nonce。请为每个响应生成新的随机值，并写入该响应的策略：

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::GraphiQLSource;

# let nonce = "r4nd0m";
let page = GraphiQLSource::build()
    .endpoint("/graphql")
    .assets_url("https://assets.example")
    .nonce(nonce)
    .finish();
let policy = format!(
    "script-src 'nonce-{nonce}' https://assets.example; \
     style-src 'unsafe-inline' https://assets.example; \
     worker-src blob: https://assets.example"
);
```

编辑器会自行添加样式和 worker，它们没有 nonce。如果 `style-src` 中有 nonce，浏览器就会忽略 `'unsafe-inline'`，因此这里的 `style-src` 没有 nonce。

GraphiQL 通过[内省](visibility.md)显示模式的文档，因此服务端不能关闭内省。
