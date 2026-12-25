# Axum

## Request example

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## Which requests are accepted

A `POST` request needs the content type `application/json` or `application/graphql-response+json`, or `multipart/form-data` with the feature `multipart`. Other bodies are refused with status 415, as any web page can make a browser send them with the cookies of its user.

A multipart request and a `GET` request are refused with status 400 unless they have the header `x-graphql-turbo-preflight` or `apollo-require-preflight`, which a web page can only send after the browser asked your server. A `GET` request can have a JSON content type instead. It only executes queries, and a mutation is answered with status 405.

`http::RequestOptions` changes these headers or turns the check off, limits the number of requests in a batch, which is 1,000 by default, and has the limits of uploads. Extractors such as `GraphQLRequest` take the options from the layer `axum::Extension(options)`.

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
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

The header `Accept` of the request decides on both. A client that names `application/graphql-response+json` gets that type, and status 400 for a request that is refused before it is executed, such as one with a syntax error, an unknown field or a wrong variable. Every other client gets `application/json`, and status 200 for these requests. A request that was executed has status 200 in both, also if some of its fields failed. A client that takes neither type is refused with status 406.

What is no GraphQL request at all has the status of its error in both types, such as 400 for a body that is not JSON. The response is a GraphQL response with the error, and `extensions.code` says which one it is.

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
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```

A client has 3 seconds to initialise the connection; `connection_init_timeout` changes this.
