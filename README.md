> **graphql-turbo** is a maintained fork of
> [async-graphql](https://github.com/async-graphql/async-graphql). It exists to
> take in fixes that wait upstream, to make crates that use the library compile
> much faster, and to offer [sonic-rs](https://github.com/cloudwego/sonic-rs) as
> an optional JSON library. What has changed so far is in the
> [changelog](CHANGELOG.md#fork). The rest of this file comes from async-graphql's
> README; its links and badges lead to that project.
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

[Book](https://async-graphql.github.io/async-graphql/en/index.html) • [中文文档](https://async-graphql.github.io/async-graphql/zh-CN/index.html) • [Docs](https://docs.rs/graphql-turbo) • [GitHub repository](https://github.com/async-graphql/async-graphql) • [Cargo package](https://crates.io/crates/graphql-turbo)

---

![ci status](https://github.com/async-graphql/async-graphql/workflows/CI/badge.svg)
[![code coverage](https://codecov.io/gh/graphql-turbo/graphql-turbo/branch/master/graph/badge.svg)](https://codecov.io/gh/graphql-turbo/graphql-turbo/)
[![Crates.io version](https://img.shields.io/crates/v/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)
[![docs.rs docs](https://img.shields.io/badge/docs-latest-blue.svg)](https://docs.rs/graphql-turbo)
[![downloads](https://img.shields.io/crates/d/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](https://github.com/async-graphql/async-graphql/compare)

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
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();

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

I strongly recommend limiting the [complexity and depth](https://async-graphql.github.io/async-graphql/en/depth_and_complexity.html?highlight=complex#limiting-query-complexity) of queries in a production environment to avoid possible DDos attacks.

- [SchemaBuilder.limit_complexity](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_complexity)
- [SchemaBuilder.limit_depth](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_depth)
- [SchemaBuilder.limit_directives](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_directives)

## Features

- Static and dynamic schemas are fully supported
- Fully supports async/await
- Type safety
- Rustfmt friendly (Procedural Macro)
- Custom scalars
- Minimal overhead
- Easy integration ([axum](https://crates.io/crates/axum), [actix-web](https://crates.io/crates/actix-web))
- Upload files (Multipart request), with the `multipart` feature
- Subscriptions (WebSocket transport), with the `ws` feature of the integration
- Custom extensions
- Error extensions
- Limit query complexity/depth
- Batch queries
- Apollo Persisted Queries
- Apollo Tracing extension
- Apollo Federation(v2)

> **Note**: Minimum supported Rust version: 1.97.0 or later

## Examples

Upstream keeps examples in [a repository of its own](https://github.com/async-graphql/examples). They use async-graphql's crates.

## Integrations

Integrations are what glue `graphql-turbo` with your web server, here are provided ones, or you can build your own!

- Actix-web [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)
- Axum [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)

Both serve subscriptions over WebSockets with their `ws` feature, which is off by default. Subscriptions as a multipart response over HTTP do not need it.

## Crate features

This crate offers the following features. Only `serde_json` is activated by default. The integration crates have features of their own: `serde_json` and `sonic-rs`, which activate those of this crate, and `ws`.

| feature                        | enables                                                                                                                                                                                       |
| :----------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **`apollo_tracing`**           | Enable the [Apollo tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.ApolloTracing.html).                                                               |
| **`apollo_persisted_queries`** | Enable the [Apollo persisted queries extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/apollo_persisted_queries/struct.ApolloPersistedQueries.html).                   |
| **`chrono`**                   | Integrate with the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                                         |
| **`chrono-duration`**          | Integrate the durations of the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                             |
| **`chrono-tz`**                | Integrate with the [`chrono-tz` crate](https://crates.io/crates/chrono-tz).                                                                                                                   |
| **`dataloader`**               | Support [DataLoader](dataloader/struct.DataLoader.html).                                                                                                                                      |
| **`decimal`**                  | Integrate with the [`rust_decimal` crate](https://crates.io/crates/rust_decimal).                                                                                                             |
| **`dynamic-schema`**           | Support dynamic schema                                                                                                                                                                        |
| **`graphiql`**                 | Enables the [GraphiQL IDE](https://github.com/graphql/graphiql) integration                                                                                                                   |
| **`jiff`**                     | Integrate with the [`jiff` crate](https://crates.io/crates/jiff).                                                                                                                             |
| **`log`**                      | Enable the [Logger extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Logger.html).                                                                              |
| **`multipart`**                | Accept file uploads, which come in multipart requests. The files are kept in memory.                                                                                                          |
| **`raw_value`**                | Write a `RawValue` of [`serde_json`](https://crates.io/crates/serde_json) as it is. Activates `serde_json`.                                                                                   |
| **`regex`**                    | Support the `regex` validator, with the [`regex` crate](https://crates.io/crates/regex).                                                                                                      |
| **`secrecy`**                  | Integrate with the [`secrecy` crate](https://crates.io/crates/secrecy).                                                                                                                       |
| **`serde_json`**               | Read and write JSON with [`serde_json`](https://crates.io/crates/serde_json), and convert from and to its types. Activated by default.                                                        |
| **`sonic-rs`**                 | Read and write JSON with [`sonic-rs`](https://crates.io/crates/sonic-rs), also when `serde_json` is activated.                                                                                |
| **`string_number`**            | Enable the [StringNumber](types/struct.StringNumber.html).                                                                                                                                    |
| **`time`**                     | Integrate with the [`time` crate](https://github.com/time-rs/time).                                                                                                                           |
| **`tokio`**                    | Provide the spawner and the timer for [`tokio`](https://crates.io/crates/tokio). The integration crates activate it.                                                                          |
| **`tracing`**                  | Enable the [Tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Tracing.html).                                                                            |
| **`tempfile`**                 | Keep the uploaded files of a request in a temporary file instead of in memory. Activates `multipart`.                                                                                         |
| **`uuid`**                     | Integrate with the [`uuid` crate](https://crates.io/crates/uuid).                                                                                                                             |
| **`url`**                      | Integrate with the [`url` crate](https://crates.io/crates/url).                                                                                                                               |

### JSON

One of `serde_json` and `sonic-rs` has to be activated. To use sonic-rs and build without `serde_json`, turn the default features off, and activate the features you need:

```toml
[dependencies]
graphql-turbo = { version = "8.0.0", default-features = false, features = ["sonic-rs", "graphiql", "tempfile"] }
graphql-turbo-axum = { version = "8.0.0", default-features = false, features = ["sonic-rs", "ws"] }
axum = "0.8"
```

axum's own `json` feature, one of its defaults, uses `serde_json`. `actix-web` always does.

### Extra Extensions

Additional extensions are available in the [`graphql-turbo-extras`](./extras) crate. These extensions require additional dependencies and are maintained separately.

See the [extras crate README](./extras/README.md) for more information.

### Observability

One of the tools used to monitor your graphql server in production is Apollo Studio. Apollo Studio is a cloud platform that helps you build, monitor, validate, and secure your organization's data graph.
Add the extension crate [`async_graphql_apollo_studio_extension`](https://github.com/async-graphql/async_graphql_apollo_studio_extension) to make this available.

## Who's using `graphql-turbo` in production?

- [Vector](https://vector.dev/)
- [DiveDB](https://divedb.net)
- [Kairos Sports tech](https://kairostech.io/)
- [AxieInfinity](https://axieinfinity.com/)
- [Nando's](https://www.nandos.co.uk/)
- [Prima.it](https://www.prima.it/)
- [VoxJar](https://voxjar.com/)
- [Zenly](https://zen.ly/)
- [Brevz](https://brevz.io/)
- [thorndyke](https://www.thorndyke.ai/)
- [My Data My Consent](https://mydatamyconsent.com/)

## Community Showcase

- [rust-actix-graphql-sqlx-postgresql](https://github.com/camsjams/rust-actix-graphql-sqlx-postgresql)
  Using GraphQL with Rust and Apollo Federation
- [entity-rs](https://github.com/chipsenkbeil/entity-rs) A simplistic framework based on TAO, Facebook's distributed database for Social Graph.
- [vimwiki-server](https://github.com/chipsenkbeil/vimwiki-rs/tree/master/vimwiki-server) Provides graphql server to inspect and manipulate vimwiki files.
- [Diana](https://github.com/arctic-hen7/diana) Diana is a GraphQL system for Rust that's designed to work as simply as possible out of the box, without sacrificing configuration ability.
- [cindythink](https://www.cindythink.com/)
- [sudograph](https://github.com/sudograph/sudograph)
- [grpc_graphql_gateway](https://github.com/Protocol-Lattice/grpc_graphql_gateway) is an open-source protoc plugin that generates GraphQL execution server code from your gRPC/Protocol Buffers definitions.

## Blog Posts

- [Async GraphQL with Rust](https://formidable.com/blog/2022/async-graphql-with-rust-1/)
- [GraphQL in Rust](https://romankudryashov.com/blog/2020/12/graphql-rust/)
- [How to implement a Rust micro-service using Rocket, GraphQL, PostgreSQL](https://lionkeng.medium.com/how-to-implement-a-rust-micro-service-using-rocket-graphql-postgresql-a3f455f2ae8b)
- [Running GraphQL on Lambda with Rust](https://dylananthony.com/posts/graphql-lambda-rust)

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
