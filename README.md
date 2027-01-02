<div align="center">

# graphql-turbo

**A high-performance GraphQL server library for Rust that follows the GraphQL specification**

[Book](docs/src/content/docs/index.md) • [Docs](https://docs.rs/graphql-turbo) • [GitHub repository](https://github.com/scryer-media/graphql-turbo) • [Cargo package](https://crates.io/crates/graphql-turbo)

[![Crates.io version](https://img.shields.io/crates/v/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)
[![docs.rs docs](https://img.shields.io/badge/docs-latest-blue.svg)](https://docs.rs/graphql-turbo)
[![downloads](https://img.shields.io/crates/d/graphql-turbo.svg)](https://crates.io/crates/graphql-turbo)

</div>

graphql-turbo is a GraphQL server library for Rust. You define a schema with Rust types and macros, or build one at run time, and serve it with axum or actix-web.

It is a hard fork of [async-graphql](https://github.com/async-graphql/async-graphql). A schema is written the same way, and what is underneath takes a different approach: the macros describe each type as data, with one small function for each field, and a request is planned once and its response written straight to JSON. The fork is developed on its own. It is not rebased onto async-graphql, and it does not stay compatible with it.

## Goals

- **GraphQL compliant.** Schemas and results follow the [GraphQL specification](https://spec.graphql.org/). Where the library and the specification differ, the library is wrong.
- **Ultra fast codegen and compile times.** The macros generate little code, so a crate that defines a schema builds quickly, also on a small CI machine.
- **Fast at run time, with minimal memory overhead.** A request is answered with as little work and as little memory as it needs.

The fork also takes in fixes that are waiting to be merged into async-graphql, and it reads and writes JSON with [sonic-rs](https://github.com/cloudwego/sonic-rs) by default, and with `serde_json` on targets with 32 bits or when you choose it.

## Compile time

The time to build a crate that defines a schema, after the library itself is built, and the most memory that rustc holds while it does. The same schema is built with both libraries, graphql-turbo with `resolvers` and `serde_json`, async-graphql with its default features, in the `dev` profile:

| Types in the schema | graphql-turbo | async-graphql 8.0.0-rc.5 | Times as long | Memory, graphql-turbo | Memory, async-graphql |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 24 | 0.4 s | 1.5 s | 3.6 | 192 MiB | 332 MiB |
| 112 | 0.9 s | 5.7 s | 6.1 | 274 MiB | 886 MiB |
| 442 | 2.9 s | 22.8 s | 7.8 | 557 MiB | 2.6 GiB |
| 1,102 | 7.2 s | 60.8 s | 8.5 | 1.1 GiB | 5.9 GiB |
| 2,752 | 18.1 s | 159.9 s | 8.8 | 2.4 GiB | 13.5 GiB |

The library and what it depends on build from nothing in 9.0 s, against 12.8 s. With every feature of each library turned on, the largest schema takes 18.1 s and 2.5 GiB, against 243.9 s and 14.4 GiB.

These are from an Apple M1 Max with Rust 1.97.1, the better of two builds. `cargo xtask compile-bench versus` measures them again on a Mac; the schema is that of a shop, with customers, orders, inputs, a union, queries and mutations.

## Run time

What a server does for a request once it has the query: run it and write the response as JSON. One schema and the same requests with both libraries, in the `release` profile, with sonic-rs as the JSON engine of graphql-turbo, as by default, and the features `dataloader`, `dynamic-schema` and `tokio` of both. Memory is the most that is allocated at once for the request:

| Case | graphql-turbo | async-graphql 8.0.0-rc.5 | Times as long | Memory, graphql-turbo | Memory, async-graphql |
| :--- | ---: | ---: | ---: | ---: | ---: |
| The smallest query | 2.0 µs | 3.6 µs | 1.8 | 1.7 KiB | 4.0 KiB |
| 100 objects | 10.6 µs | 222.9 µs | 21.0 | 11.9 KiB | 175.3 KiB |
| A query of a real application, 19 kB of response | 128.4 µs | 455.7 µs | 3.5 | 59.0 KiB | 245.1 KiB |
| A response of 1 MB | 0.58 ms | 17.84 ms | 30.9 | 1.0 MiB | 15.7 MiB |
| A subscription of 100 events | 30.9 µs | 117.6 µs | 3.8 | 25.0 KiB | 38.9 KiB |
| Building the schema | 32.4 µs | 63.4 µs | 2.0 | 57.1 KiB | 125.9 KiB |

Behind axum on the same machine, with 16 clients, the query of a real application is answered 8,269 times a second, against 3,735, and the 100 objects 71,820 times, against 7,967.

These are from the same Apple M1 Max, the best of five rounds. `cargo run --release` in `benches/versus` measures them again, and with `http` the requests over HTTP.

## Coming from async-graphql

The [migration guide](docs/src/content/docs/migrating_from_async_graphql.md) goes through what to change to move an application over, and the [changelog](CHANGELOG.md) has everything that differs. graphql-turbo numbers its own versions from 1.0.0; they do not continue those of async-graphql.

The fork supports axum and actix-web. It does not carry the poem, rocket and warp integrations.

## Getting started

graphql-turbo needs Rust 1.97.0 or later. The two examples below use these dependencies:

```toml
[dependencies]
graphql-turbo = { version = "2.2.0", features = ["graphiql"] }
graphql-turbo-axum = "2.2.0"
axum = "0.8"
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
```

Each one starts a server on port 8000 that answers the query `{ howdy }` and shows the GraphiQL IDE in a browser.

### Static schema

A static schema is written as Rust types, and the macros check it when the program is compiled.

```rs
use std::error::Error;

use graphql_turbo::{http::GraphiQLSource, EmptyMutation, EmptySubscription, Object, Schema};
use graphql_turbo_axum::GraphQL;
use axum::{Router, response::{Html, IntoResponse}, routing::get, serve::ListenerExt};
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
    let listener = TcpListener::bind("0.0.0.0:8000").await?.tap_io(|connection| {
        let _ = connection.set_nodelay(true);
    });
    axum::serve(listener, app).await?;
    Ok(())
}
```

### Dynamic schema

A dynamic schema is built while the program runs, for a schema that is not known when it is compiled. It needs the `dynamic-schema` feature of `graphql-turbo` as well as `graphiql`.

```rs
use std::error::Error;

use graphql_turbo::{Value, dynamic::*, http::GraphiQLSource};
use graphql_turbo_axum::GraphQL;
use axum::{Router, response::{Html, IntoResponse}, routing::get, serve::ListenerExt};
use tokio::net::TcpListener;

async fn graphiql() -> impl IntoResponse {
    Html(GraphiQLSource::build().finish())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let query = Object::new("Query").field(Field::new(
        "howdy",
        TypeRef::named_nn(TypeRef::STRING),
        |_| FieldFuture::from_value(Some(Value::from("partner"))),
    ));

    // create the schema
    let schema = Schema::build(query.type_name(), None, None).register(query).finish()?;

    // start the http server
    let app = Router::new().route("/", get(graphiql).post_service(GraphQL::new(schema)));
    println!("GraphiQL: http://localhost:8000");
    let listener = TcpListener::bind("0.0.0.0:8000").await?.tap_io(|connection| {
        let _ = connection.set_nodelay(true);
    });
    axum::serve(listener, app).await?;
    Ok(())
}
```

More examples: async-graphql keeps [a repository of examples](https://github.com/async-graphql/examples). They are written for async-graphql's crates, so they do not build with graphql-turbo as they are.

## What it offers

- Static and dynamic schemas
- async/await throughout
- Type safety
- Procedural macros that rustfmt can format
- Scalars for dates, times and durations (of `time`, `jiff` and `chrono`), UUIDs, bytes, 64-bit and exact numbers, and your own
- Validators for arguments and input fields
- [Guards](docs/src/content/docs/field_guard.md) on types and fields
- Integrations for [axum](https://crates.io/crates/axum) and [actix-web](https://crates.io/crates/actix-web), and what [a server of your own](docs/src/content/docs/http_requests.md#a-server-of-your-own) needs
- File uploads (multipart requests), with the `multipart` feature
- Subscriptions over WebSockets, with the `ws` feature of the integration, and as a multipart response over HTTP
- [`@defer` and `@stream`](docs/src/content/docs/http_requests.md#responses-in-parts) for queries and mutations, with the `incremental-delivery` feature, after a draft of the specification. The tests run them with Apollo Client
- [An orderly end](docs/src/content/docs/websockets.md#when-the-server-stops) for WebSockets and streamed responses when the server stops
- Custom extensions
- Error extensions
- Limits on query complexity and depth
- [Limits on what one request can use](docs/src/content/docs/limits.md), on by default: its size, its nesting, its response and its memory. A [report](docs/src/content/docs/limits.md#what-a-request-uses) says how much a request used, and a [safe maximum](docs/src/content/docs/limits.md#the-safe-maximum) is there for requests that you trust
- Requests that are [nested deep](docs/src/content/docs/limits.md#deeper-requests), with the `grow-stack` feature
- Batch queries
- Persisted queries, registered by clients or from a list
- Apollo Tracing extension
- Apollo Federation (v2)

## Security

**Limit queries in production.** A client chooses the query it sends, and a large or deeply nested one can keep a server busy. [Complexity and depth](docs/src/content/docs/depth_and_complexity.md) explains the limits, which are set on the schema builder:

- [SchemaBuilder.limit_complexity](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_complexity)
- [SchemaBuilder.limit_depth](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_depth)
- [SchemaBuilder.limit_directives](https://docs.rs/graphql-turbo/latest/graphql_turbo/struct.SchemaBuilder.html#method.limit_directives)

**Cross-site request forgery is refused by the integrations.** Any web page can make a visitor's browser send a request to your server with that visitor's cookies. The integrations refuse the requests a page can send that way:

- A `POST` request needs a JSON content type.
- A `GET` request or a multipart request needs the header `x-graphql-turbo-preflight` or `apollo-require-preflight`.
- A `GET` request never executes a mutation.

`http::RequestOptions` has the settings for these checks and for the number of requests in a batch.

**`unsafe` is kept small.** It is denied by default and allowed only in named modules, where every block states why it is sound.

## Integrations

An integration connects graphql-turbo to your web server. Two are provided, and you can write your own.

- axum: [graphql-turbo-axum](https://crates.io/crates/graphql-turbo-axum)
- actix-web: [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)

Both provide the services `GraphQL` and `GraphQLSubscription`, which take data from the HTTP request with `request_data`.

With axum, prefer these services to a handler of your own. A handler written with the extractors works as well, but axum compiles it again for its types, and that costs build time. In a server with four routes, the last crate has 80,037 lines of LLVM IR when every route is a service, and 105,832 when two of the routes are handlers (rustc 1.97.1, `cargo xtask compile-bench ir-report --binary`).

Subscriptions over WebSockets need the `ws` feature of the integration, which is off by default. Subscriptions sent as a multipart response over HTTP work without it.

With actix-web, a server that sends multipart responses should set `HttpServer::h1_allow_half_closed(false)`. By default, actix-web goes on with a request whose client has left until it writes to the connection again. The part that is sent every 30 seconds when there is nothing else bounds that time.

## Crate features

Only `resolvers`, `serde_json` and `sonic-rs` are on by default. The integration crates have the features `serde_json` and `sonic-rs`, which turn on the features of the same names in this crate, and `ws`. They have `incremental-delivery` too, which does the same.

The **adds** column is what a feature costs to build. It is what the feature adds to a debug build of this crate and its dependencies from nothing, in billions of instructions of rustc 1.97.1 on an Apple M5 Max (`cargo xtask compile-bench features`). For scale, the build takes 166.1 with `resolvers` and `serde_json`, and 95.3 with no feature. When reading the column:

- A dependency that your build has anyway adds nothing, so features that share a dependency add less together than the sum of their rows.
- The same build differs by up to 1 from one run to the next.

| feature                        | enables                                                                                                                                                                                       |    adds |
| :----------------------------- | :-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------: |
| **`apollo_tracing`**           | Enable the [Apollo tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.ApolloTracing.html).                                                               |     0.4 |
| **`big-numbers`**              | The scalars `BigInt` and `BigDecimal`, exact numbers of any size.                                                                                                                             |     0.7 |
| **`bytes`**                    | The `Bytes` of the [`bytes` crate](https://crates.io/crates/bytes) as the scalar `Bytes`, and in `Value::Binary`. `resolvers` activates it.                                                   |     0.2 |
| **`chrono`**                   | The types of the [`chrono` crate](https://crates.io/crates/chrono), which is no longer maintained. New types are added for `time` and `jiff` only.                                            |    13.4 |
| **`chrono-duration`**          | The durations of the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                                       |    13.0 |
| **`chrono-local`**             | The scalar for `chrono::DateTime<Local>` in a build without `resolvers`, which has it anyway. It needs the clock of `chrono`.                                                                 |    13.4 |
| **`chrono-tz`**                | The time zones of the [`chrono-tz` crate](https://crates.io/crates/chrono-tz), which is no longer maintained.                                                                                 |    42.8 |
| **`dataloader`**               | Support [DataLoader](dataloader/struct.DataLoader.html).                                                                                                                                      |     1.3 |
| **`decimal`**                  | Integrate with the [`rust_decimal` crate](https://crates.io/crates/rust_decimal).                                                                                                             |     9.9 |
| **`dynamic-schema`**           | Support dynamic schema. Activates `resolvers`.                                                                                                                                                |     6.6 |
| **`graphiql`**                 | Enables the [GraphiQL IDE](https://github.com/graphql/graphiql) integration                                                                                                                   |     0.6 |
| **`grow-stack`**               | Add to the stack for a request that is nested deep, so that `limit_recursive_depth` can be up to 256. Needs a C compiler.                                                                     |    38.3 |
| **`hash-rapidhash`**           | Hash with [`rapidhash`](https://crates.io/crates/rapidhash) in the hash tables, instead of with [`foldhash`](https://crates.io/crates/foldhash).                                              |     4.4 |
| **`hash-siphash`**             | Hash with the hasher of the standard library in the hash tables, also when `hash-rapidhash` is activated.                                                                                     |     0.0 |
| **`incremental-delivery`**     | [`@defer` and `@stream`](docs/src/content/docs/http_requests.md#responses-in-parts) for queries and mutations, after a draft of the specification. Activates `resolvers`.                     |    10.9 |
| **`jiff`**                     | The dates, times, durations and time zones of the [`jiff` crate](https://crates.io/crates/jiff), version 1.                                                                                   |    21.9 |
| **`log`**                      | Enable the [Logger extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Logger.html).                                                                              |     0.8 |
| **`multipart`**                | Accept file uploads, which come in multipart requests. The files are kept in memory.                                                                                                          |     1.4 |
| **`persisted-queries`**        | Accept the hash of a query in place of its text, with [persisted queries](https://docs.rs/graphql-turbo/latest/graphql_turbo/persisted_queries/index.html).                                   |    24.1 |
| **`raw_value`**                | Write a `RawValue` of [`serde_json`](https://crates.io/crates/serde_json) as it is. Activates `serde_json`.                                                                                   |     0.5 |
| **`regex`**                    | Support the `regex` validator, with the [`regex` crate](https://crates.io/crates/regex).                                                                                                      |    34.1 |
| **`resolvers`**                | Compile the resolvers, and all else that executes a request. Activated by default. Without it, a program can only write `Schema::sdl` to a file.                                              |    59.2 |
| **`secrecy`**                  | Integrate with the [`secrecy` crate](https://crates.io/crates/secrecy).                                                                                                                       |     0.9 |
| **`serde_json`**               | Read and write JSON with [`serde_json`](https://crates.io/crates/serde_json), and convert from and to its types. Activated by default.                                                        |    11.6 |
| **`sonic-rs`**                 | Read and write JSON with [`sonic-rs`](https://crates.io/crates/sonic-rs), also when `serde_json` is activated. Activated by default.                                                          |    70.3 |
| **`string_number`**            | Enable the [StringNumber](types/struct.StringNumber.html).                                                                                                                                    |     5.6 |
| **`time`**                     | The dates, times and durations of the [`time` crate](https://github.com/time-rs/time), version 0.3.                                                                                           |    16.9 |
| **`tokio`**                    | Provide the spawner and the timer for [`tokio`](https://crates.io/crates/tokio). The integration crates activate it.                                                                          |     7.8 |
| **`tracing`**                  | Enable the [Tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Tracing.html).                                                                            |     3.5 |
| **`tempfile`**                 | Keep the uploaded files of a request in a temporary file instead of in memory. Activates `multipart`.                                                                                         |    27.3 |
| **`uuid`**                     | Integrate with the [`uuid` crate](https://crates.io/crates/uuid).                                                                                                                             |     1.9 |
| **`url`**                      | Integrate with the [`url` crate](https://crates.io/crates/url).                                                                                                                               |    59.1 |

### Scalars and validators

[Scalars and error codes](docs/src/content/docs/scalars.md) lists the scalars with their formats, limits and features, and the codes of the errors that validators make.

### JSON

A build with `resolvers` needs at least one of `serde_json` and `sonic-rs`, and both are on by default. When both are on, sonic-rs is the one that reads and writes JSON on a target with 64 bits, and `serde_json` on one with 32 bits. sonic-rs has no code for x86 with 32 bits, where `serde_json` has to be on. To read and write with `serde_json` everywhere, turn the default features off and name `resolvers` and `serde_json`. To build without `serde_json` at all, turn them off and name the features you need:

```toml
[dependencies]
graphql-turbo = { version = "2.2.0", default-features = false, features = ["resolvers", "sonic-rs", "graphiql", "tempfile"] }
graphql-turbo-axum = { version = "2.2.0", default-features = false, features = ["sonic-rs", "ws"] }
axum = "0.8"
```

Your web server may still bring `serde_json` into the build: axum's own `json` feature, one of its defaults, uses it, and `actix-web` always does.

### Extra extensions

The [`graphql-turbo-extras`](./extras) crate has more extensions. They need dependencies that the main crate does not, so they are kept in a crate of their own. See its [README](./extras/README.md).

## References

- [GraphQL](https://graphql.org)
- [GraphQL Multipart Request](https://github.com/jaydenseric/graphql-multipart-request-spec)
- [Multipart HTTP protocol for GraphQL subscriptions](https://www.apollographql.com/docs/router/executing-operations/subscription-multipart-protocol/)
- [GraphQL Cursor Connections Specification](https://facebook.github.io/relay/graphql/connections.htm)
- [GraphQL over WebSocket Protocol](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
- [Apollo Tracing](https://github.com/apollographql/apollo-tracing)
- [Apollo Federation](https://www.apollographql.com/docs/apollo-server/federation/introduction)

## Acknowledgements

graphql-turbo stands on years of work by other people.

- **async-graphql.** The library began as [async-graphql](https://github.com/async-graphql/async-graphql), written by sunli and Koxiaet and improved by its many contributors. The way a schema is written, the macros and most of what a user of the library sees are their design. The history of this repository keeps their commits, so `git log` and `git blame` name them.
- **The yaaytravel fork.** The compile-time and runtime work of [yaaytravel/async-graphql](https://github.com/yaaytravel/async-graphql) is what this fork started from.

Thank you. This README also began as async-graphql's.

## License

Licensed under either of

- Apache License, Version 2.0,
  ([LICENSE-APACHE](./LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](./LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.
