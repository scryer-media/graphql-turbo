# Actix-web

## Request example

When you define your `actix_web::App` you need to pass in the Schema as data. 

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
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

`http::RequestOptions` changes these headers or turns the check off, limits the number of requests in a batch, which is 1,000 by default, and has the limits of uploads. Register it with `app_data`, without a `web::Data` around it. Where there is none, `MultipartOptions` in the `app_data` are used for the limits of uploads.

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
| 400 | The body is not JSON, or the document does not parse. |
| 422 | The JSON is no GraphQL request, for example because it has no `query`, or the document, the variables or the name of the operation do not fit the schema. |
| 405, 406, 415 | The method, the `Accept` header or the content type of the request is not supported. |

The response is always a GraphQL response, and `extensions.code` says which error it is. A batch has status 200 with a result for each of its requests, unless all of it is refused.

The header `Accept` decides on the content type. A client that names `application/graphql-response+json` gets that type if it does not prefer `application/json`, which is what every other client gets for a response with status 200. An error is sent as `application/graphql-response+json` to every client that accepts it, also with `*/*` or without the header, and as `application/json` only to the others.
`PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` have status 200 as well: they are no failure, but tell the client to send the query.


Status 200 for a response with both `data` and `errors` is deliberate: the draft of GraphQL over HTTP also names 294 for these, but that status is not registered, and the draft itself has examples with 200.

Some clients take any status but 200 for a failure of the network, and do not show the errors in the body. For these, `RequestOptions::default().legacy_status(true)` answers every GraphQL request that could be read with status 200 if the response is `application/json`.

## Subscription example

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-actix-web = { version = "8.0.0", features = ["ws"] }
```

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::*;
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use actix_web::{web, HttpRequest, HttpResponse};
use graphql_turbo_actix_web::GraphQLSubscription;
async fn index_ws(
    schema: web::Data<Schema<Query, EmptyMutation, EmptySubscription>>,
    req: HttpRequest,
    payload: web::Payload,
) -> actix_web::Result<HttpResponse> {
    GraphQLSubscription::new(Schema::clone(&*schema)).start(&req, payload)
}
```

A client has 3 seconds to initialise the connection; `connection_init_timeout` changes this.
