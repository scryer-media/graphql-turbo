---
title: Quickstart
---

This page builds a server with axum. The one for [actix-web](integrations_to_actix_web.md) differs only in the last step.

## Dependencies

```toml
[dependencies]
axum = "0.8"
graphql-turbo = { version = "8.0.0", features = ["graphiql"] }
graphql-turbo-axum = "8.0.0"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
```

JSON is read and written with `serde_json`, or with `sonic-rs` if you ask for that. [Cargo features](features.md) has the rest that can be turned on.

## Write a schema

A schema has a query type, and may have a mutation type and a subscription type. A type is a Rust type with one of the macros. `i32`, `f64`, `bool`, `String`, `Option<T>` and `Vec<T>` are what you would expect in GraphQL, and [scalars](scalars.md) has more.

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

The type has the name `Query`, and the comment is the description of the field. An argument that is not an `Option` is required.

## Execute a query

This schema has only a query type, so `EmptyMutation` and `EmptySubscription` are in the places of the others. `Schema::new` returns an error if the types do not make a valid schema.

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

## Serve it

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

Open `http://localhost:8000` for [GraphiQL](graphiql.md), or send a request:

```shell
curl localhost:8000 --json '{ "query": "{ add(a: 1, b: 2) }" }'
```

## Next

- [Objects](define_simple_object.md) and the other types
- [Context](context.md), for the database connection and the user of a request
- [Errors](error_handling.md)
- [Limits](limits.md), before the server is on the internet
