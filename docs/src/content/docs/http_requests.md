---
title: HTTP requests
---

The [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) integrations share `http::RequestOptions`. This page describes the default behavior of their GraphQL endpoints.

## Which requests are accepted

| Method | Where to send the operation | Default requirements |
| --- | --- | --- |
| JSON `POST` | Request body | `application/json` or `application/graphql-response+json` |
| Multipart `POST` | Form parts | `multipart/form-data`, the `multipart` feature and a preflight header |
| `GET` | URL parameters | Query operations only. Supply a preflight header or a JSON content type. |

For `GET`, percent-encode the parameters you use. Pass `query` and `operationName` as strings and encode `variables` and `extensions` as JSON. A mutation over `GET` returns 405. An unsupported request content type returns 415.

A cross-origin HTML form can submit a request with the user's cookies when browser policy permits. It cannot set a custom header. Requiring one helps prevent [cross-site request forgery](https://developer.mozilla.org/en-US/docs/Web/Security/Attacks/CSRF) because a browser needs CORS permission to send it across origins. Allow only trusted origins to send credentialed requests.

By default, the integrations accept a nonempty `x-graphql-turbo-preflight` or `apollo-require-preflight` header. A failed check returns 400. The header does not authenticate the caller.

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

Send a JSON array of requests to receive an array of responses. Requests in the batch can run concurrently, including mutations. For ordered writes, use top-level fields in [one mutation](query_and_mutation.md) or wait for one response before sending the next request. A batch normally returns 200 unless rejected as a whole. Set `allow_batch(false)` to reject all batches.

## Status and content type

A completed operation returns 200 even if some fields failed. Check `errors` in the body. A request rejected before execution or stopped by a limit can have a different status.

| Status | When |
| --- | --- |
| 400 | The body is not JSON or cannot be decoded, or the document does not parse. |
| 422 | Invalid GraphQL request, unknown operation, invalid variables, validation failure or a [schema limit](limits.md) exceeded. |
| 405, 406, 415 | The method, the `Accept` header, the content type or the compression of the request is not supported. |
| 413 | The JSON or a file is larger than its limit, or there are too many values, files, parts or headers. |

When either integration rejects a request, the response body is still a GraphQL error response. Read `errors[].extensions.code` even on a non-200 status. [Error codes](error_codes.md) lists the status for each library error.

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
