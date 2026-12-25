---
title: Quickstart
---

## Add dependency libraries

```toml
[dependencies]
graphql-turbo = "8.0.0"
graphql-turbo-actix-web = "8.0.0" # If you need to integrate into actix-web
graphql-turbo-axum = "8.0.0" # If you need to integrate into axum
```

JSON is read and written with `serde_json`. The feature `sonic-rs` of these crates uses [sonic-rs](https://crates.io/crates/sonic-rs) instead; turn their default features off to build without `serde_json`.

Other features are off until you ask for them, among them `graphiql`, `dynamic-schema`, `dataloader`, `multipart` for file uploads, and `ws` of the integration crates for subscriptions over WebSockets.

## Write a Schema

The Schema of a GraphQL contains a required Query, an optional Mutation, and an optional Subscription. These object types are described using the structure of the Rust language. The field of the structure corresponds to the field of the GraphQL object.

`Async-graphql` implements the mapping of common data types to GraphQL types, such as `i32`, `f64`, `Option<T>`, `Vec<T>`, etc. Also, you can [extend these base types](custom_scalars.md), which are called scalars in the GraphQL.

Here is a simple example where we provide just one query that returns the sum of `a` and `b`.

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

## Execute the query

In our example, there is only a Query without a Mutation or Subscription, so we create the Schema with `EmptyMutation` and `EmptySubscription`, and then call `Schema::execute` to execute the Query.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#
# struct Query;
# #[Object]
# impl Query {
#   async fn version(&self) -> &str { "1.0" }    
# }
# async fn other() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let res = schema.execute("{ add(a: 10, b: 20) }").await;
# }
```

## Output the query results as JSON

```rust,ignore
let json = res.to_json(); // The bytes of the JSON text
```

## Web server integration
All examples are in the [sub-repository](https://github.com/async-graphql/examples), located in the examples directory.

```shell
git submodule update # update the examples repo
cd examples && cargo run --bin [name]
```

For more information, see the [sub-repository](https://github.com/async-graphql/examples) README.md.