> **graphql-turbo** is a maintained fork of
> [async-graphql](https://github.com/async-graphql/async-graphql). It exists to
> take in fixes that wait upstream, to make crates that use the library compile
> much faster, and to offer [sonic-rs](https://github.com/cloudwego/sonic-rs) as
> an optional JSON library. What has changed so far is in the
> [changelog](CHANGELOG.md#fork). This file began as async-graphql's README.
>
> To move an application over, see the [migration guide](docs/src/content/docs/migrating_from_async_graphql.md).
>
> It includes the compile-time and runtime work of the
> [yaaytravel fork](https://github.com/yaaytravel/async-graphql), with thanks to
> its authors.
>
> The fork supports axum and actix-web. The poem, rocket and warp integrations are
> not carried by the fork.

<div align="center">
<samp>

# graphql-turbo

**a high-performance graphql server library that's fully specification compliant**

</samp>

[Book](docs/src/content/docs/index.md) • [中文文档](docs/src/content/docs/zh-cn/index.md) • [Docs](https://docs.rs/graphql-turbo) • [GitHub repository](https://github.com/scryer-media/graphql-turbo) • [Cargo package](https://crates.io/crates/graphql-turbo)

---

[![Crates.io version](https://img.shields.io/crates/v/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)
[![docs.rs docs](https://img.shields.io/badge/docs-latest-blue.svg)](https://docs.rs/graphql-turbo)
[![downloads](https://img.shields.io/crates/d/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)

_`unsafe` is denied by default and allowed only in named modules, where every block states why it is sound._

</div>

## Static schema

This example uses `graphql-turbo` with the `graphiql` feature, `graphql-turbo-axum`, `axum`, and `tokio` with the features `macros`, `net` and `rt-multi-thread`.

```rs
use std::error::Error;

use graphql_turbo::{http::GraphiQLSource, EmptyMutation, EmptySubscription, Object, Schema};
use graphql_turbo_axum::GraphQL;
use axum::{Router, response::{Html, IntoResponse}, routing::get};
use tokio::net::TcpListener;

struct Query;

#[Object]
impl Query {
    async fn howdy(&self) -> &'static str {
        "partner"
    }
}

async fn graphiql() -> impl IntoResponse {
    Html(GraphiQLSource::build().finish())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // create the schema
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();

    // start the http server
    let app = Router::new().route("/", get(graphiql).post_service(GraphQL::new(schema)));
    println!("GraphiQL: http://localhost:8000");
    axum::serve(TcpListener::bind("0.0.0.0:8000").await?, app).await?;
    Ok(())
}
```

## Dynamic schema

Requires the `dynamic-schema` feature to be enabled, and `graphiql` as above.

```rs
use std::error::Error;

use graphql_turbo::{dynamic::*, http::GraphiQLSource};
use graphql_turbo_axum::GraphQL;
use axum::{Router, response::{Html, IntoResponse}, routing::get};
use tokio::net::TcpListener;

async fn graphiql() -> impl IntoResponse {
    Html(GraphiQLSource::build().finish())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let query = Object::new("Query").field(Field::new(
        "howdy",
        TypeRef::named_nn(TypeRef::STRING),
        |_| FieldFuture::new(async { "partner" }),
    ));

    // create the schema
    let schema = Schema::build(query.type_name(), None, None).register(query).finish()?;

    // start the http server
    let app = Router::new().route("/", get(graphiql).post_service(GraphQL::new(schema)));
    println!("GraphiQL: http://localhost:8000");
    axum::serve(TcpListener::bind("0.0.0.0:8000").await?, app).await?;
    Ok(())
}
```

## ⚠️Security

I strongly recommend limiting the [complexity and depth](docs/src/content/docs/depth_and_complexity.md) of queries in a production environment to avoid possible DDos attacks.

- [SchemaBuilder.limit_complexity](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_complexity)
- [SchemaBuilder.limit_depth](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_depth)
- [SchemaBuilder.limit_directives](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_directives)

The integrations refuse the requests that any web page can make a browser send to your server with the cookies of its user, that is cross-site request forgery: a `POST` request needs a JSON content type, and a `GET` or a multipart request the header `x-graphql-turbo-preflight` or `apollo-require-preflight`. A `GET` request never executes a mutation. `http::RequestOptions` has the settings for this and for the number of requests in a batch.

## Features

- Static and dynamic schemas are fully supported
- Fully supports async/await
- Type safety
- Rustfmt friendly (Procedural Macro)
- Scalars for dates, durations, UUIDs, bytes, 64-bit and exact numbers, and custom ones
- Validators of arguments and input fields
- Minimal overhead
- Easy integration ([axum](https://crates.io/crates/axum), [actix-web](https://crates.io/crates/actix-web))
- Upload files (Multipart request), with the `multipart` feature
- Subscriptions (WebSocket transport), with the `ws` feature of the integration
- Custom extensions
- Error extensions
- Limit query complexity/depth
- Batch queries
- Persisted queries, registered by clients or from a list
- Apollo Tracing extension
- Apollo Federation(v2)

> **Note**: Minimum supported Rust version: 1.97.0 or later

## Examples

Upstream keeps examples in [a repository of its own](https://github.com/async-graphql/examples). They use async-graphql's crates.

## Integrations

Integrations are what glue `graphql-turbo` with your web server, here are provided ones, or you can build your own!

- Actix-web [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)
- Axum [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)

With axum, serve with the services `GraphQL` and `GraphQLSubscription`, which take data from the HTTP request with `request_data`. Both are there for actix-web too. A handler of your own with the extractors works as well, but axum compiles it again for its types: the last crate of a server with four routes has 80,037 lines of LLVM IR with services alone, and 105,832 if two of the routes are handlers (rustc 1.97.1, `cargo xtask compile-bench ir-report --binary`).

Both serve subscriptions over WebSockets with their `ws` feature, which is off by default. Subscriptions as a multipart response over HTTP do not need it.

## Crate features

This crate offers the following features. Only `resolvers` and `serde_json` are activated by default. The integration crates have features of their own: `serde_json` and `sonic-rs`, which activate those of this crate, and `ws`.

The last column is what a feature adds to a build of this crate and its dependencies from nothing, in billions of instructions of rustc 1.97.1 for a debug build on an Apple M5 Max (`cargo xtask compile-bench features`). With the default features it takes 149.5, and without any 91.5. A dependency that your build has anyway adds nothing, so features that share one add less than their sum. The same build differs by up to 1 from one run to the next.

| feature                        | enables                                                                                                                                                                                       |    adds |
| :----------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------: |
| **`apollo_tracing`**           | Enable the [Apollo tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.ApolloTracing.html).                                                               |    13.1 |
| **`big-numbers`**              | The scalars `BigInt` and `BigDecimal`, exact numbers of any size.                                                                                                                             |     0.7 |
| **`bytes`**                    | The `Bytes` of the [`bytes` crate](https://crates.io/crates/bytes) as the scalar `Bytes`, and in `Value::Binary`. `resolvers` activates it.                                                   |     0.2 |
| **`chrono`**                   | Integrate with the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                                         |    13.6 |
| **`chrono-duration`**          | Integrate the durations of the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                             |    13.0 |
| **`chrono-local`**             | The scalar for `chrono::DateTime<Local>` in a build without `resolvers`, which has it anyway. It needs the clock of `chrono`.                                                                 |    13.4 |
| **`chrono-tz`**                | Integrate with the [`chrono-tz` crate](https://crates.io/crates/chrono-tz).                                                                                                                   |    42.8 |
| **`dataloader`**               | Support [DataLoader](dataloader/struct.DataLoader.html).                                                                                                                                      |     1.3 |
| **`decimal`**                  | Integrate with the [`rust_decimal` crate](https://crates.io/crates/rust_decimal).                                                                                                             |     9.9 |
| **`dynamic-schema`**           | Support dynamic schema. Activates `resolvers`.                                                                                                                                                |     6.6 |
| **`graphiql`**                 | Enables the [GraphiQL IDE](https://github.com/graphql/graphiql) integration                                                                                                                   |     0.6 |
| **`hash-rapidhash`**           | Hash with [`rapidhash`](https://crates.io/crates/rapidhash) in the hash tables, instead of with [`foldhash`](https://crates.io/crates/foldhash).                                              |     4.4 |
| **`hash-siphash`**             | Hash with the hasher of the standard library in the hash tables, also when `hash-rapidhash` is activated.                                                                                     |     0.0 |
| **`jiff`**                     | Integrate with the [`jiff` crate](https://crates.io/crates/jiff).                                                                                                                             |    21.3 |
| **`log`**                      | Enable the [Logger extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Logger.html).                                                                              |     0.8 |
| **`multipart`**                | Accept file uploads, which come in multipart requests. The files are kept in memory.                                                                                                          |     1.4 |
| **`persisted-queries`**        | Accept the hash of a query in place of its text, with [persisted queries](https://docs.rs/graphql-turbo/latest/graphql_turbo/persisted_queries/index.html).                                   |    24.1 |
| **`raw_value`**                | Write a `RawValue` of [`serde_json`](https://crates.io/crates/serde_json) as it is. Activates `serde_json`.                                                                                   |     0.5 |
| **`regex`**                    | Support the `regex` validator, with the [`regex` crate](https://crates.io/crates/regex).                                                                                                      |    34.1 |
| **`resolvers`**                | Compile the resolvers, and all else that executes a request. Activated by default. Without it, a program can only write `Schema::sdl` to a file.                                              |    47.0 |
| **`secrecy`**                  | Integrate with the [`secrecy` crate](https://crates.io/crates/secrecy).                                                                                                                       |     0.9 |
| **`serde_json`**               | Read and write JSON with [`serde_json`](https://crates.io/crates/serde_json), and convert from and to its types. Activated by default.                                                        |    11.0 |
| **`sonic-rs`**                 | Read and write JSON with [`sonic-rs`](https://crates.io/crates/sonic-rs), also when `serde_json` is activated.                                                                                |    70.3 |
| **`string_number`**            | Enable the [StringNumber](types/struct.StringNumber.html).                                                                                                                                    |     5.6 |
| **`time`**                     | Integrate with the [`time` crate](https://github.com/time-rs/time).                                                                                                                           |    17.9 |
| **`tokio`**                    | Provide the spawner and the timer for [`tokio`](https://crates.io/crates/tokio). The integration crates activate it.                                                                          |     7.8 |
| **`tracing`**                  | Enable the [Tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Tracing.html).                                                                            |     3.5 |
| **`tempfile`**                 | Keep the uploaded files of a request in a temporary file instead of in memory. Activates `multipart`.                                                                                         |    27.3 |
| **`uuid`**                     | Integrate with the [`uuid` crate](https://crates.io/crates/uuid).                                                                                                                             |     1.9 |
| **`url`**                      | Integrate with the [`url` crate](https://crates.io/crates/url).                                                                                                                               |    59.1 |

### Scalars and validators

[Scalars and error codes](docs/src/content/docs/scalars.md) lists the scalars with their formats, limits and features, and the codes of the errors that validators make.

### JSON

With `resolvers`, one of `serde_json` and `sonic-rs` has to be activated too. To use sonic-rs and build without `serde_json`, turn the default features off, and activate the features you need:

```toml
[dependencies]
graphql-turbo = { version = "8.0.0", default-features = false, features = ["resolvers", "sonic-rs", "graphiql", "tempfile"] }
graphql-turbo-axum = { version = "8.0.0", default-features = false, features = ["sonic-rs", "ws"] }
axum = "0.8"
```

axum's own `json` feature, one of its defaults, uses `serde_json`. `actix-web` always does.

### Extra Extensions

Additional extensions are available in the [`graphql-turbo-extras`](./extras) crate. These extensions require additional dependencies and are maintained separately.

See the [extras crate README](./extras/README.md) for more information.

## References

- [GraphQL](https://graphql.org)
- [GraphQL Multipart Request](https://github.com/jaydenseric/graphql-multipart-request-spec)
- [Multipart HTTP protocol for GraphQL subscriptions](https://www.apollographql.com/docs/router/executing-operations/subscription-multipart-protocol/)
- [GraphQL Cursor Connections Specification](https://facebook.github.io/relay/graphql/connections.htm)
- [GraphQL over WebSocket Protocol](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
- [Apollo Tracing](https://github.com/apollographql/apollo-tracing)
- [Apollo Federation](https://www.apollographql.com/docs/apollo-server/federation/introduction)

## License

Licensed under either of

- Apache License, Version 2.0,
  ([LICENSE-APACHE](./LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](./LICENSE-MIT) or http://opensource.org/licenses/MIT)
  at your option.
