---
title: Axum
---

Mount `graphql_turbo_axum::GraphQL` with `route_service` to serve GraphQL over both `GET` and `POST`. To reserve `GET` for the GraphiQL editor, use `post_service` as in the [quickstart](quickstart.md).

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

## The listener

Turn on `TCP_NODELAY` for the connections that the server accepts. `axum::serve` leaves it off:

```rust,no_run
# extern crate axum;
# extern crate tokio;
use axum::{Router, serve::ListenerExt};

# #[tokio::main]
# async fn main() -> std::io::Result<()> {
# let app = Router::new();
let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await?.tap_io(|connection| {
    let _ = connection.set_nodelay(true);
});
axum::serve(listener, app).await
# }
```

Without it, the system can hold back a small write until the client has acknowledged the one before, which takes about 40 ms on Linux. That is for a response that is sent in more than one piece: one [in parts](http_requests.md#responses-in-parts), a subscription, or a large body over HTTP/2, which can wait many times. Actix-web turns it on by itself.

## Data of the HTTP request

`GraphQL::request_data` and `GraphQLSubscription::request_data` take a function that sees what is before the body, such as the headers, the URI and the extensions that a layer has set, and puts data into the request or the connection. A resolver finds it with `Context::data`. What `WebSocketOptions::on_connection_init` returns is added to that of the connection, and takes the place of what has the same type. This needs the `ws` feature for the second one:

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
use graphql_turbo::{Data, Value, http::WebSocketOptions};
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
    .options(WebSocketOptions::default().on_connection_init(on_connection_init));
let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema).request_data(token))
    .route_service("/ws", subscriptions);
```

The function is called for each request of a batch. It cannot wait. To look up a session in a database, use a layer that puts the session into the extensions of the HTTP request, and take it from there. A middleware of axum can also refuse the request before any of this runs.

## Services and handlers

`GraphQL` and `GraphQLSubscription` are services. A handler of your own does the same with the extractors `GraphQLRequest` and `GraphQLBatchRequest`, and can do more. [Quickstart](quickstart.md) has one. Prefer the services where they are enough: axum compiles a handler anew for its types, in the crate of your server.

A handler that only has data of its own for a WebSocket, like a session that it waited for, starts the connection of a `GraphQLSubscription`. It has the checks and the options of the service:

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use axum::{extract::State, http::request::Parts, response::Response};
# use graphql_turbo::Data;
# use graphql_turbo_axum::GraphQLSubscription;
# struct Session;
# async fn session(_: &Parts) -> Result<Session, Response> { Ok(Session) }
async fn subscribe(
    State(subscriptions): State<GraphQLSubscription>,
    parts: Parts,
) -> Result<Response, Response> {
    let mut data = Data::default();
    data.insert(session(&parts).await?);
    Ok(subscriptions.start_with_data(parts, data).await)
}
```

## Options

[HTTP requests](http_requests.md) says which requests are accepted, what limits they have, and which status and content type a response gets. `RequestOptions` changes these. The extractors take them from the layer `graphql_turbo_axum::GraphQLOptions(options)`, on a route or on the router, and the service has a method:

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

## Compression and the order of layers

This library neither compresses nor decompresses. A request with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415. The limits of `RequestOptions` count the bytes after decompression, and reading stops where one is passed, so a small body cannot become a large one in memory.

With `tower-http` and its features `limit`, `decompression-gzip` and `compression-gzip`, or those of other encodings, a request passes a limit on what is sent, then the decompression, then the handler, and the response is compressed after that. In a `Router`, each layer is around those before it:

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# extern crate tower_http;
# use axum::Router;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Schema, SimpleObject, http::RequestOptions};
# use graphql_turbo_axum::GraphQL;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
# let options = RequestOptions::default();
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

By itself, `CompressionLayer` also compresses `multipart/mixed`, the type of a streamed response, which `compress` above leaves out. If you want these compressed, use `async-compression` 0.4.31 or later. It sends what it has while the stream waits, and an older one keeps a part back until more parts follow.

## Subscriptions

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-axum = { version = "2.0.0", features = ["ws"] }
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

[WebSockets](websockets.md) has the protocols, the limits and the `WebSocketOptions` that change them. By default, only a web page of the same host can open a connection: see [pages of other sites](websockets.md#pages-of-other-sites).

`GraphQL` also runs subscriptions, over HTTP. A client that prefers `multipart/mixed;boundary=graphql;subscriptionSpec=1.0` in its `Accept` header to the types of JSON gets each event as a part of the response, with the result as the `payload`: `{"payload":{"data":{"value":1}}}`. The answer to a query has one such part. [Responses in parts](http_requests.md#responses-in-parts) has the timers of these.
