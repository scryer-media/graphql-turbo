---
title: Axum
---

## Request example

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## Data of the HTTP request

`GraphQL::request_data` and `GraphQLSubscription::request_data` take a function that sees what is before the body, such as the headers, the URI and the extensions that a layer has set, and puts data into the request or the connection. A resolver finds it with `Context::data`. What `on_connection_init` returns is added to that of the connection, and takes the place of what has the same type. This needs the `ws` feature for the second one:

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#     async fn user(&self, ctx: &Context<'_>) -> Option<String> {
#         ctx.data_opt::<Token>().map(|token| token.0.clone())
#     }
# }
# let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo::{Data, Value};
use graphql_turbo_axum::{GraphQL, GraphQLSubscription};
use axum::{Router, http::{header::AUTHORIZATION, request::Parts}};

struct Token(String);

fn token(parts: &Parts, data: &mut Data) {
    let value = parts.headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    if let Some(token) = value.and_then(|value| value.strip_prefix("Bearer ")) {
        data.insert(Token(token.to_owned()));
    }
}

async fn on_connection_init(payload: Value) -> Result<Data> {
    let mut data = Data::default();
    if let Value::Object(payload) = payload
        && let Some(Value::String(token)) = payload.get("token")
    {
        data.insert(Token(token.to_string()));
    }
    Ok(data)
}

let subscriptions = GraphQLSubscription::new(schema.clone())
    .request_data(token)
    .on_connection_init(on_connection_init);
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).request_data(token))
    .route_service("/ws", subscriptions);
```

The function is called for each request of a batch. It cannot wait. To look up a session in a database, use a layer that puts the session into the extensions of the HTTP request, and take it from there. A middleware of axum can also refuse the request before any of this runs.

## Services and handlers

Serve with `GraphQL` and `GraphQLSubscription`, as above. A handler of your own with the extractors `GraphQLRequest` and `GraphQLProtocol` does the same, and can do more, but axum compiles a handler anew for its types. For a server with one route for requests and one for subscriptions, each in both forms, the last crate has

| The routes | Lines of LLVM IR | Functions | Instructions of rustc |
| --- | ---: | ---: | ---: |
| two services and two handlers | 105,832 | 2,349 | 4.64 billion |
| four services, two with data | 80,037 | 1,799 | 3.39 billion |

in a debug build with rustc 1.97.1 on an Apple M5 Max. This is the crate that is compiled again after every change of the server.

## Which requests are accepted

A `POST` request needs the content type `application/json` or `application/graphql-response+json`, or `multipart/form-data` with the feature `multipart`. Other bodies are refused with status 415, as any web page can make a browser send them with the cookies of its user.

A multipart request and a `GET` request are refused with status 400 unless they have the header `x-graphql-turbo-preflight` or `apollo-require-preflight`, which a web page can only send after the browser asked your server. A `GET` request can have a JSON content type instead. It only executes queries, and a mutation is answered with status 405.

`http::RequestOptions` changes these headers or turns the check off, limits the number of requests in a batch, which is 1,000 by default, and the size of its JSON, which is 16 MiB, and has the limits of uploads. Extractors such as `GraphQLRequest` take the options from the layer `graphql_turbo_axum::GraphQLOptions(options)`, which goes on a route or on the router.

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo::http::{MultipartOptions, RequestOptions};
use graphql_turbo_axum::GraphQL;
use axum::Router;

let options = RequestOptions::default()
    .max_batch_size(10)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options));
```

## Status and content type

A request that was executed has status 200, also if some of its fields failed. One that is refused before that has the same status for every client:

| Status | When |
| --- | --- |
| 400 | The body is not JSON or cannot be decoded, or the document does not parse. |
| 422 | The JSON is no GraphQL request, for example because it has no `query`, or the document, the variables or the name of the operation do not fit the schema. |
| 405, 406, 415 | The method, the `Accept` header, the content type or the compression of the request is not supported. |
| 413 | The JSON or a file is larger than its limit. |

The response is always a GraphQL response, and `extensions.code` says which error it is. A batch has status 200 with a result for each of its requests, unless all of it is refused.

`PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` have status 200 as well: they are no failure, but tell the client to send the query.

The header `Accept` decides on the content type. A client that names `application/graphql-response+json` gets that type if it does not prefer `application/json`, which is what every other client gets for a response with status 200. An error is sent as `application/graphql-response+json` to every client that accepts it, also with `*/*` or without the header, and as `application/json` only to the others.

Status 200 for a response with both `data` and `errors` is deliberate: the draft of GraphQL over HTTP also names 294 for these, but that status is not registered, and the draft itself has examples with 200.

Some clients take any status but 200 for a failure of the network, and do not show the errors in the body. For these, `RequestOptions::default().legacy_status(true)` answers every GraphQL request that could be read with status 200 if the response is `application/json`.

## Compression and the order of layers

This library neither compresses nor decompresses. A request with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415. The limits of `RequestOptions` count the bytes after decompression, and reading stops where one is passed, so a small body cannot become a large one in memory.

With `tower-http` and its features `limit`, `decompression-gzip` and `compression-gzip`, or those of other encodings, a request passes a limit on what is sent, then the decompression, then the handler, and the response is compressed after that. In a `Router`, each layer is around those before it:

```rust,ignore
use tower_http::{
    compression::{
        CompressionLayer,
        predicate::{DefaultPredicate, NotForContentType, Predicate},
    },
    decompression::RequestDecompressionLayer,
    limit::RequestBodyLimitLayer,
};

// Streamed responses are not compressed.
let compress = DefaultPredicate::new().and(NotForContentType::const_new("multipart/mixed"));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).options(options))
    .layer(CompressionLayer::new().compress_when(compress))
    .layer(RequestDecompressionLayer::new())
    .layer(RequestBodyLimitLayer::new(20 * 1024 * 1024));
```

The `DefaultBodyLimit` of axum does not apply to this handler or its extractors. Set the limits in `RequestOptions`, also those for uploads: a file has at most 256 MiB by default.

`CompressionLayer` leaves out `text/event-stream` by itself, but not `multipart/mixed`, the type of a streamed response. If you want these compressed, use `async-compression` 0.4.31 or later. It sends what it has while the stream waits, and an older one keeps a part back until more parts follow.

## Subscription example

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-axum = { version = "8.0.0", features = ["ws"] }
```

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```

A client has 3 seconds to initialise the connection; `connection_init_timeout` changes this. `on_connection_init`, `on_ping`, `keepalive_timeout`, `max_operations` and `max_operations_size` are there as well.
