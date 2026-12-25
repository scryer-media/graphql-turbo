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

页面从 `esm.sh` 加载脚本，因此浏览器必须能够访问它，服务端的 `Content-Security-Policy` 也必须允许它。GraphiQL 通过[内省](visibility.md)显示模式的文档，因此服务端不能关闭内省。
