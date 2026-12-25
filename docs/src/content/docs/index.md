---
title: Introduction
---

Build a GraphQL server in Rust with `graphql-turbo`. Define fields as Rust methods. The `#[Object]` macro exposes those methods to clients. Use `fn` for synchronous work and `async fn` when a resolver needs to wait for I/O.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The sum of two numbers.
    fn add(&self, a: i32, b: i32) -> Result<i32> {
        a.checked_add(b).ok_or_else(|| Error::new("Sum out of range"))
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ add(a: 1, b: 2) }").await;
assert_eq!(response.data, value!({ "add": 3 }));
# }
```

Running this example returns `{"data":{"add":3}}`. The client chooses the field and arguments. `schema.execute` validates the query, calls `Query::add` and puts the result under the selected field name.

**Start here**

- [Build and run an axum server](quickstart.md) or [use actix-web](integrations_to_actix_web.md).
- [Choose Rust types for your schema](typesystem.md) and [test a query](testing.md).
- [Port an existing async-graphql server](migrating_from_async_graphql.md).

`graphql-turbo` follows the [specification of September 2025](https://spec.graphql.org/September2025/). There are queries, mutations and subscriptions, [uploads](query_and_mutation.md#file-uploads), [persisted queries](persisted_queries.md), a [DataLoader](dataloader.md), [Apollo Federation](apollo_federation.md) and [schemas that are built at run time](dynamic_schema.md). The servers it works with out of the box are [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md).

## Where it comes from

`graphql-turbo` is a hard fork of [async-graphql](https://github.com/async-graphql/async-graphql) by its authors and contributors, to whom most of the design is owed. It includes the work of the [fork of yaaytravel](https://github.com/yaaytravel/async-graphql) on compile time and run time, with thanks to its authors.

It does not stay compatible with async-graphql. The [migration guide](migrating_from_async_graphql.md) has every change that a server or a client can see.

## What is different

- **Compile time.** The macros write less code, and more of the library is compiled once instead of again in your crate. A program that only writes the schema to a file [needs no resolvers](sdl_export.md#a-build-without-the-resolvers).
- **Run time.** Responses are written as text while the fields are resolved. A schema can [keep the documents](run_time.md#keep-the-documents) that clients send again and again, checked and planned.
- **Limits.** Nearly everything that a client can make large [has a limit](limits.md), and most limits are on by default.
- **Errors.** Each error of the library has [a code](error_codes.md) that stays the same.
- **Requests.** The integrations refuse [requests that any web page can cause](http_requests.md#which-requests-are-accepted).
- **Scalars.** `DateTime`, `Date`, `Duration`, `UUID`, `Bytes`, `Long` and more [need no other crate](scalars.md).

`cargo xtask compile-bench` and `cargo xtask run-bench` in the repository measure the first two on your machine.

## Who it is for

It is for servers with a large schema, whose build time matters, and for servers that face clients they do not control. It needs Rust 1.97 or later. If you need poem, warp, rocket or WebAssembly, use async-graphql.

Before serving public traffic, review [HTTP request handling](http_requests.md) and set [query limits](limits.md) for your schema.
