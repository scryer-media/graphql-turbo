---
title: Actix-web
---

Register `graphql_turbo_actix_web::GraphQL` as a handler on a resource. The handler owns a cloneable schema. The example serves GraphQL at `/`.

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{App, web};
use graphql_turbo_actix_web::GraphQL;

let app = App::new().service(web::resource("/").to(GraphQL::new(schema)));
```

If you need a custom handler, register the schema as `web::Data` on the `App` so the handler can extract it.

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::web;
use graphql_turbo_actix_web::{GraphQLRequest, GraphQLResponse};

async fn index(
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}
```

## Options

[HTTP requests](http_requests.md) says which requests are accepted, what limits they have, and which status and content type a response gets. `RequestOptions` changes these. Register it with `app_data`, without a `web::Data` around it. `GraphQL::options` sets them for one handler, and comes before those of the application.

```rust
# extern crate graphql_turbo;
# extern crate actix_web;
use actix_web::App;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_batch_size(10)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
let app = App::new().app_data(options);
```

## Compression and the order of layers

This library neither compresses nor decompresses. A request with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415. The limits of `RequestOptions` count the bytes after decompression, and reading stops where one is passed, so a small body cannot become a large one in memory.

Actix-web only decompresses in its own extractors, so a server that takes compressed requests needs a middleware for it. This one needs the feature `compress-gzip` of `actix-web`:

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Schema, SimpleObject, http::RequestOptions};
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
# let options = RequestOptions::default();
use actix_web::{
    App, Error, HttpMessage,
    body::MessageBody,
    dev::{Decompress, Payload, ServiceRequest, ServiceResponse},
    middleware::{Compress, Next, from_fn},
    web,
};
use graphql_turbo_actix_web::GraphQL;

async fn decompress(
    mut request: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let gzip = request
        .headers()
        .get("content-encoding")
        .is_some_and(|encoding| encoding == "gzip");
    if gzip {
        let body = request.take_payload();
        let body = Decompress::from_headers(body, request.headers()).limit(20 * 1024 * 1024);
        request.set_payload(Payload::Stream {
            payload: Box::pin(body),
        });
        request.headers_mut().remove("content-encoding");
    }
    next.call(request).await
}

let app = App::new()
    .app_data(options)
    .wrap(from_fn(decompress))
    .wrap(Compress::default())
    .service(web::resource("/").to(GraphQL::new(schema)));
```

A request passes the decompression with its limit, then the handler, and the response is compressed after that. Without `limit`, each piece that arrives is decompressed whole before the handler sees it. The `PayloadConfig` of actix-web does not apply to this handler or its extractors. Set the limits in `RequestOptions`, also those for uploads: a file has at most 256 MiB by default.

`Compress` also compresses streamed responses, which are `multipart/mixed`. Use `actix-http` 3.18.12 or later for this. It sends what it has while the stream waits, and an older one keeps a part back until more parts follow.

## Refused requests

A request can be refused before its body has arrived, for example because the body is too long. Actix-web then sends the answer and reads on for the time of `HttpServer::client_disconnect_timeout`, which is 1 second by default, before it closes the connection. A client that takes longer than that to send the rest can see a broken connection in place of the answer. Set a longer time if your clients send large bodies over slow connections.

A server that is built with `HttpService::build()` of `actix-http` has no such time unless you set `client_disconnect_timeout` there. It does not read on, and any client that still sends can lose the answer.

## Subscriptions

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-actix-web = { version = "2.0.0", features = ["ws"] }
```

`GraphQLSubscription` is a handler for all connections. `request_data`, which `GraphQL` has as well, puts data that comes from the HTTP request into each of them, or into each request of a batch, where a resolver finds it with `Context::data`:

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{App, HttpRequest, http::header::AUTHORIZATION, web};
use graphql_turbo_actix_web::{GraphQL, GraphQLSubscription};

struct Token(String);

fn token(request: &HttpRequest, data: &mut Data) {
    if let Some(Ok(value)) = request.headers().get(AUTHORIZATION).map(|value| value.to_str()) {
        data.insert(Token(value.to_owned()));
    }
}

let graphql = GraphQL::new(schema.clone()).request_data(token);
let subscriptions = GraphQLSubscription::new(schema).request_data(token);
let app = App::new()
    .route("/", web::post().to(graphql))
    .route("/ws", web::get().to(subscriptions));
```

A handler of your own can wait for something first, and then start the connection:

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# struct Session;
# async fn session(_: &HttpRequest) -> actix_web::Result<Session> { Ok(Session) }
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::GraphQLSubscription;

async fn index_ws(
    subscriptions: web::Data<GraphQLSubscription>,
    request: HttpRequest,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    let mut data = Data::default();
    data.insert(session(&request).await?);
    subscriptions.start_with_data(&request, payload, data)
}
```

[WebSockets](websockets.md) has the protocols, the limits and the `WebSocketOptions` that change them. By default, only a web page of the same host can open a connection: see [pages of other sites](websockets.md#pages-of-other-sites).

`GraphQL` also runs subscriptions, over HTTP. A client that prefers `multipart/mixed;boundary=graphql;subscriptionSpec=1.0` in its `Accept` header to the types of JSON gets each event as a part of the response, with the result as the `payload`: `{"payload":{"data":{"value":1}}}`. The answer to a query has one such part. [Responses in parts](http_requests.md#responses-in-parts) has the timers of these.

## Clients that leave

A server that sends responses in parts should set `h1_allow_half_closed(false)`:

```rust,no_run
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use actix_web::{web, App, HttpServer};
use graphql_turbo_actix_web::GraphQL;

# async fn serve() -> std::io::Result<()> {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
HttpServer::new(move || {
    App::new().service(web::resource("/graphql").to(GraphQL::new(schema.clone())))
})
.h1_allow_half_closed(false)
.bind("127.0.0.1:8000")?
.run()
.await
# }
```

By default, actix-web takes a client that closes its connection for one that has only sent its last request and still reads. The operation then runs on until the server writes to that connection and fails. With `false`, the operation ends as soon as the client leaves.

Without this setting, the part that is sent when there was nothing else for 30 seconds bounds how long that takes. `MultipartResponseOptions::keepalive_interval` sets a shorter interval. The setting is one of `HttpServer`, so the integration cannot make it for you. It is for HTTP/1 only.

Over HTTP/2, actix-web notices that a client left only when it sends something to it. So a subscription, or a response in parts, ends with the next part that is sent, at the latest with the one that is sent when there was nothing else for 30 seconds. A query with one response runs to its end.

## HTTP/2

This integration does not turn on the feature `http2` of actix-web. If you turn it on, actix-web serves HTTP/2 with the crate `h2` 0.3, which has the advisory [RUSTSEC-2026-0258](https://rustsec.org/advisories/RUSTSEC-2026-0258) and no release that fixes it: the fix is in `h2` 0.4.16. Until actix-web uses that, serve HTTP/1 from actix-web and let a proxy in front of it speak HTTP/2 with clients.
