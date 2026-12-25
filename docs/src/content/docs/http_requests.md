---
title: HTTP requests
---

What this page says holds for [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) alike. The settings are in `http::RequestOptions`.

## Which requests are accepted

A `POST` request needs the content type `application/json` or `application/graphql-response+json`, or `multipart/form-data` with the feature `multipart`. Other bodies are refused with status 415.

A `GET` request has `query`, `operationName`, `variables` and `extensions` in its URL, the last two as JSON. It only executes queries: a mutation is answered with status 405.

Any web page can make a browser send some requests to your server with the cookies of its user, which is called cross-site request forgery. So a multipart request and a `GET` request are refused with status 400 unless they have the header `x-graphql-turbo-preflight` or `apollo-require-preflight` with any value but an empty one. A web page can only send these after the browser asked your server. A `GET` request can have a JSON content type instead.

`also_preflight_headers` adds a header that your clients send already, and `only_preflight_headers` replaces the two. `preflight_check(false)` turns the check off: a server that knows its users by cookies needs another protection then.

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .also_preflight_headers(["x-own-client"])
    .max_batch_size(10)
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
# assert_eq!(options.max_batch_size, 10);
```

[Limits](limits.md#requests-over-http) has all that can be limited, and the defaults.

## Batches

A body can be a list of requests, and the answer is the list of their responses, with status 200 unless all of it is refused. They run at the same time, mutations too, so send what has to come first in a request of its own. A server that wants no batches sets `allow_batch(false)`.

## Status and content type

A request that was executed has status 200, also if some of its fields failed. One that is refused before that has the same status for every client:

| Status | When |
| --- | --- |
| 400 | The body is not JSON or cannot be decoded, or the document does not parse. |
| 422 | The JSON is no GraphQL request, for example because it has no `query`, or the document, the variables or the name of the operation do not fit the schema. Also when a [limit](limits.md) of the schema is passed. |
| 405, 406, 415 | The method, the `Accept` header, the content type or the compression of the request is not supported. |
| 413 | The JSON or a file is larger than its limit. |

The body is always a GraphQL response, and `extensions.code` says which error it is. [Error codes](error_codes.md) has the status of each.

`PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` have status 200 as well: they are no failure, but tell the client to send the query.

The header `Accept` decides on the content type. A client that names `application/graphql-response+json` gets that type if it does not prefer `application/json`, which is what every other client gets for a response with status 200. An error is sent as `application/graphql-response+json` to every client that accepts it, also with `*/*` or without the header, and as `application/json` only to the others.

A client that accepts neither type is refused with status 406 before anything is executed. `accept_check(false)` is for a handler that answers with something else, such as `text/event-stream`.

Status 200 for a response with both `data` and `errors` is deliberate: the draft of GraphQL over HTTP also names 294 for these, but that status is not registered, and the draft itself has examples with 200.

Some clients take any status but 200 for a failure of the network, and do not show the errors in the body. For these, `RequestOptions::default().legacy_status(true)` answers every GraphQL request that could be read with status 200 if the response is `application/json`.

## Headers of the response

A resolver sets headers with [`Context::insert_http_header`](context.md#headers). `Cache-Control` comes from the [cache control](cache_control.md) of the fields, and is `no-store` for a response with errors.

## Requests for what has changed

With the feature `persisted-queries`, `conditional_get(true)` gives the response to a `GET` request an `ETag`, and a client that sends the tag back gets `304 Not Modified` with no body if the response is still the same. [Cache control](cache_control.md#requests-for-what-has-changed) has the details.

## Compression

This library neither compresses nor decompresses. A request with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415. The limits of `RequestOptions` count the bytes after decompression, and reading stops where one is passed, so a small body cannot become a large one in memory. The pages of the integrations show the layers.

## A server of your own

The integrations are thin. `http::check_request` decides from the method and the headers whether to read a request, and says where the GraphQL request is: `RequestSource::QueryString`, `Json` or `Multipart`. `http::parse_query_string` and `http::receive_batch_body` read it. `BatchResponse::into_http` gives the status, the headers and the body.

```rust
# extern crate graphql_turbo;
use graphql_turbo::{http::parse_query_string, *};

struct Query;

#[Object]
impl Query {
    async fn add(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = "query=query($a:Int!){add(a:$a,b:2)}&variables={\"a\":1}";
let request = parse_query_string(query).unwrap();
let response = BatchResponse::from(schema.execute(request).await).into_http();
assert_eq!(response.status(), 200);
assert_eq!(response.body(), br#"{"data":{"add":3}}"#);
# }
```
