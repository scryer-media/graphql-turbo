---
title: Actix-web
---

## Request example

When you define your `actix_web::App` you need to pass in the Schema as data. 

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::{GraphQLRequest, GraphQLResponse};
async fn index(
    // Schema now accessible here
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner()).await.into()
}
```

## Which requests are accepted

A `POST` request needs the content type `application/json` or `application/graphql-response+json`, or `multipart/form-data` with the feature `multipart`. Other bodies are refused with status 415, as any web page can make a browser send them with the cookies of its user.

A multipart request and a `GET` request are refused with status 400 unless they have the header `x-graphql-turbo-preflight` or `apollo-require-preflight`, which a web page can only send after the browser asked your server. A `GET` request can have a JSON content type instead. It only executes queries, and a mutation is answered with status 405.

`http::RequestOptions` changes these headers or turns the check off, limits the number of requests in a batch, which is 1,000 by default, and the size of its JSON, which is 16 MiB, and has the limits of uploads. Register it with `app_data`, without a `web::Data` around it. Where there is none, `MultipartOptions` in the `app_data` are used for the limits of uploads.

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

Actix-web only decompresses in its own extractors, so a server that takes compressed requests needs a middleware for it. This one needs the feature `compress-gzip` of `actix-web`:

```rust,ignore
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

`Compress` also compresses streamed responses, which are `multipart/mixed` or `text/event-stream`. Use `actix-http` 3.18.12 or later for this. It sends what it has while the stream waits, and an older one keeps a part back until more parts follow.

## Subscription example

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-actix-web = { version = "8.0.0", features = ["ws"] }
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

A client has 3 seconds to initialise the connection; `connection_init_timeout` changes this.
