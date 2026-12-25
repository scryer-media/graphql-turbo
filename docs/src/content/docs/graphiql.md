---
title: GraphiQL
---

Enable `graphiql` to serve the [GraphiQL](https://github.com/graphql/graphiql) browser editor with `http::GraphiQLSource`. This example serves the editor at `/graphiql`, sends HTTP operations to `/graphql` and connects to `/ws` for subscriptions. The WebSocket route needs the `ws` feature on `graphql-turbo-axum`.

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

| Method | |
| --- | --- |
| `endpoint` | Where requests go. The default is the address of the page. |
| `subscription_endpoint` | Where subscriptions go. |
| `header` | A header of each request. |
| `ws_connection_param` | A member of the payload of `connection_init`. |
| `credentials` | Whether the browser sends cookies: `Credentials::SameOrigin`, the default, `Include` or `Omit`. |
| `title` | The title of the page. |
| `version` | The version of GraphiQL. |

The page loads its scripts from `esm.sh`, so the browser needs access to that, and a `Content-Security-Policy` of your server has to allow it. GraphiQL shows the documentation of a schema with [introspection](visibility.md), so it needs a server that has not turned it off.
