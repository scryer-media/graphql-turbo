---
title: Quickstart
---

Build an axum server that adds two integers. Run a query in memory, then send the same query over HTTP. The schema also works with [actix-web](integrations_to_actix_web.md).

## Dependencies

Use Rust 1.97 or later. Run `cargo new sum-server`, then `cd sum-server`. Replace the empty `[dependencies]` section in `Cargo.toml` with the following settings.

```toml
[dependencies]
axum = "0.8"
graphql-turbo = { version = "2.3.0", features = ["graphiql"] }
graphql-turbo-axum = "2.3.0"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
```

The library reads requests and writes responses itself, and uses `serde_json` for all other JSON. See [Cargo features](features.md#json).

## Write a schema

Every schema has a query root. Here the root is a struct with one method. Its doc comment becomes the field description in GraphiQL.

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

The schema exposes `add(a: Int!, b: Int!): Int!`. Both arguments are required because they are non-null and have no [default value](default_value.md). `checked_add` lets the resolver report an error if the sum falls outside the range of `i32`.

## Execute a query

`Schema::new` checks the schema at construction. Pass `EmptyMutation` and `EmptySubscription` for the unused roots. You can test the schema inside an async function without opening a network connection.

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

## Serve it

Replace `src/main.rs` with this complete program.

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

Start the server with `cargo run`. Open `http://127.0.0.1:8000/` for [GraphiQL](graphiql.md), or run this command in another terminal.

```shell
curl 127.0.0.1:8000 --json '{ "query": "{ add(a: 1, b: 2) }" }'
```

The response is `{"data":{"add":3}}`. Both clients use the same URL. `GET /` loads the editor, and `POST /` executes the query.

## Next

- [Objects](define_simple_object.md) and the other types
- [Context](context.md), for the database connection and the user of a request
- [Errors](error_handling.md)
- [Limits](limits.md), before the server is on the internet
