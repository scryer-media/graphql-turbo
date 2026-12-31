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

The page loads its scripts from `esm.sh`, so the browser needs access to that, and a `Content-Security-Policy` of your server has to allow it. `assets_url` names another server that answers the same paths, such as `/graphiql@5.2.2/dist/style.css`: a mirror of `esm.sh`, or your own. It can be a path of the same server, such as `/assets`.

`nonce` sets the nonce of the scripts and styles of the page. Make a new random one for each response, and name it in the policy of that response:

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

The editor adds styles and workers of its own, which have no nonce. A browser ignores `'unsafe-inline'` in a `style-src` that has a nonce as well, so that one has none here.

GraphiQL shows the documentation of a schema with [introspection](visibility.md), so it needs a server that has not turned it off.
