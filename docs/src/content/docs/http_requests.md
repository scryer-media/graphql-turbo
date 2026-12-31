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

`HEAD` returns 405, unless `RequestOptions::default().allow_head(true)` takes it as `GET`: the query is executed, and the answer has the same status and headers without the body. With axum, `get` routes have it too. In actix-web, a route needs `web::head()`, or the handler is on the resource with `to`.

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
```

[Limits](limits.md#requests-over-http) has all that can be limited, and the defaults.

## Batches

Send a JSON array of requests to receive an array of responses. Requests in the batch can run concurrently, including mutations. For ordered writes, use top-level fields in [one mutation](query_and_mutation.md) or wait for one response before sending the next request. A batch normally returns 200 unless rejected as a whole. Set `allow_batch(false)` to reject all batches.

The answer to a batch that is rejected as a whole is one object with `errors`, not an array. The `BatchHttpLink` of Apollo Client then reports that the lengths differ, and its error does not have the code. Keep its `batchMax`, which is 10 by default, no larger than `max_batch_size`.

## Status and content type

A completed operation returns 200 even if some fields failed. Check `errors` in the body. A request rejected before execution or stopped by a limit can have a different status.

| Status | When |
| --- | --- |
| 400 | The body is not JSON or cannot be decoded, or the document does not parse. |
| 422 | Invalid GraphQL request, unknown operation, invalid variables, validation failure or a [schema limit](limits.md) exceeded. |
| 405, 406, 415 | The method, the `Accept` header, the content type or the compression of the request is not supported. |
| 413 | The JSON or a file is larger than its limit, or there are too many values, files, parts or headers. |

When either integration rejects a request, the response body is still a GraphQL error response. Read `errors[].extensions.code` even on a non-200 status. [Error codes](error_codes.md) lists the status for each library error.

`PERSISTED_QUERY_NOT_FOUND` and `PERSISTED_QUERY_NOT_SUPPORTED` have status 200 as well: they are no failure, but tell the client to send the query. The [specification of GraphQL over HTTP](https://http-spec.graphql.org/September2026/#sec-Status-Codes) wants a status from 400 to 599 for every response without `data`. `persisted_query_status(true)` answers with 422, for clients that read the body of such a response.

The header `Accept` decides on the content type. A client that names `application/graphql-response+json` gets that type if it does not prefer `application/json`, which is what every other client gets for a response with status 200. An error is sent as `application/graphql-response+json` to every client that accepts it, also with `*/*` or without the header, and as `application/json` only to the others.

A client that accepts neither type is refused with status 406 before anything is executed. `accept_check(false)` is for a handler that answers with something else, such as `text/event-stream`.

A response with both `data` and `errors` has status 200. The September 2026 edition of GraphQL over HTTP recommends `294 Partial Success` for it, but the status is not registered, and an example of the same edition has 200. `partial_success_status(true)` answers with 294 if the response is `application/graphql-response+json`, so that a log or a proxy sees that something failed without reading the body. First check that everything between the server and its clients takes 294 for a success. Batches and responses in parts keep 200.

Some clients take any status but 200 for a failure of the network, and do not show the errors in the body. For these, `RequestOptions::default().legacy_status(true)` answers every GraphQL request that could be read with status 200 if the response is `application/json`.

## Headers of the response

A resolver sets headers with [`Context::insert_http_header`](context.md#headers). `Cache-Control` comes from the [cache control](cache_control.md) of the fields, and is `no-store` for a response with errors.

## Responses in parts

A client can ask for a `multipart/mixed` response in its `Accept` header, and gets it if it prefers that to the types of JSON:

- A subscription has each event as a part. The type is `multipart/mixed;boundary=graphql;subscriptionSpec=1.0`.
- With the feature `incremental-delivery`, a query or a mutation can have `@defer` and `@stream`. What is there first is the first part, and the rest comes in further parts. The type is `multipart/mixed;incrementalSpec=v0.2`, which Apollo Client sends with its `GraphQL17Alpha9Handler`.

A client can name both types for all its operations, in any order: queries and mutations then have the second one, and subscriptions the first one. If it gives them different weights with `q`, prefer the second one, or a query with `@defer` has all of its answer in one event.

Every other client has all of the answer to a query in one response, as have the requests of a batch.

With `@defer` and `@stream`, a part is resolved when the client has taken the one before it. The status is 200 and `Cache-Control` is `no-store`. A request that is refused, or that leaves nothing for later, has a usual response with its own status and headers. The headers are sent with the first part, so what a resolver sets for a later one is not sent. The directives do nothing in a handler that calls `Schema::execute`: use the `GraphQL` service of the integration.

Apollo Client 4.3.12 loses items if a list with `@stream` is inside the items of another one. It keeps the inner items of the objects that are in the first part. For an object that comes later, the inner list ends empty, without an error. Put the inner list into a fragment with `@defer`, as in `... @defer { children @stream { id } }`, or leave out its `@stream`.

What still runs ends when the client goes away. `RequestOptions::multipart_response` takes the `MultipartResponseOptions` for clients that do not say so:

- When nothing was sent for 30 seconds, the client gets a part with `{}`, which it passes over. A server notices that a client is gone when it sends something, at the latest, so this ends an operation that has nothing to send and no client. `keepalive_interval` sets another interval. A proxy in front of the server has to keep a connection for longer than that.
- When the client has taken nothing of what it is sent for 30 seconds, the operation ends, and so does the body, without its last boundary. A slow client that takes some now and then stays. When such a client stops, it is noticed after 60 seconds at most. `write_timeout` sets another time. What the server and the system keep for the client counts as taken.

`None` turns either off. A subscription, and what `@defer` and `@stream` left for later, also end [when the server stops](websockets.md#when-the-server-stops), with `RequestOptions::shutdown`. With actix-web, also [set `h1_allow_half_closed(false)`](integrations_to_actix_web.md#clients-that-leave).

## Compression

This library neither compresses nor decompresses. A request with a `Content-Encoding` that nothing in front of the handler decoded is refused with status 415. The limits of `RequestOptions` count the bytes after decompression, and reading stops where one is passed, so a small body cannot become a large one in memory. The pages of the integrations show the layers.

## A server of your own

The integrations only convert the types of their server. All that this chapter and the one on [WebSockets](websockets.md) say is in `graphql-turbo` itself, so another server needs one file of conversions.

For HTTP, `http::IncomingRequest` takes the method, the query string and the headers as a `RequestHead`, the `Runtime` that its tasks and times run on, and the body as a stream. It reads the body only if the head is accepted. `respond` reads and executes the request, and returns the status, the headers and the body, which is a stream if the client asked for `multipart/mixed`. Ask that stream for its next piece only when the client has room for it, as the `write_timeout` goes by that. Tell the `RequestHead` the version of HTTP and the authority of the URI: with HTTP/1 the rest of the body of a refused request is read and dropped, or a client that still sends would lose the answer:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::{StreamExt, stream},
    http::{IncomingRequest, RequestHead, RequestOptions, ResponseBody},
    runtime::Runtime,
    *,
};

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
let head = RequestHead::new("POST", "", [("content-type", "application/json")]);
let body = || stream::iter([Ok(r#"{"query":"{ add(a: 1, b: 2) }"}"#.into())]).boxed();

let (options, runtime) = (RequestOptions::default(), Runtime::tokio());
let response = match IncomingRequest::new(&head, options, &runtime, body) {
    // The function is for data of the server, once for each GraphQL request of the body.
    Ok(request) => request.respond(schema, |_data| {}).await,
    Err(refusal) => Err(refusal),
};
let response = response.unwrap_or_else(|refusal| refusal.to_http());
assert_eq!(response.status(), 200);
let ResponseBody::Full(body) = response.into_body() else {
    panic!("the client asked for no stream");
};
assert_eq!(body, br#"{"data":{"add":3}}"#);
# }
```

For WebSockets, implement `http::WsTransport` for the socket of the server: the next frame, whether there is place for a message, and to send one. `WebSocketOptions::accept` checks the request and chooses the protocol, and `WebSocketConnection::serve` does the rest, with all limits, timers and close codes. The documentation of `WsTransport` has the steps and an example.

If the server has a stream of messages and something that sends one, `http::MessageTransport` is a `WsTransport` of the two. Here they are channels:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    futures_util::{StreamExt, stream},
    http::{
        AcceptedWebSocket, MessageTransport, RequestHead, WebSocketConnection, WebSocketOptions,
        WsClosed, WsFrame, WsMessage,
    },
    runtime::Runtime,
    *,
};
use tokio::sync::mpsc;

async fn serve(
    schema: impl Executor,
    accepted: AcceptedWebSocket,
    mut from_client: mpsc::Receiver<String>,
    to_client: mpsc::Sender<WsMessage>,
) {
    let texts = stream::poll_fn(move |cx| from_client.poll_recv(cx));
    let frames = texts.map(|text| WsFrame::Message(text.into()));
    let socket = MessageTransport::new(frames, to_client, |to_client, message| async move {
        to_client.send(message).await.map_err(|_| WsClosed)?;
        Ok(to_client)
    });
    WebSocketConnection::new(schema, accepted)
        .serve(socket, &Runtime::tokio())
        .await;
}

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
// What the server does with a request to upgrade.
let head = RequestHead::new("GET", "", [("sec-websocket-protocol", "graphql-transport-ws")]);
let accepted = WebSocketOptions::default().accept(&head).unwrap();
let (client, from_client) = mpsc::channel(1);
let (to_client, mut received) = mpsc::channel(1);
tokio::spawn(serve(schema, accepted, from_client, to_client));

client.send(r#"{"type":"connection_init"}"#.to_string()).await.unwrap();
let answer = received.recv().await.unwrap();
assert_eq!(answer.into_text().unwrap(), r#"{"type":"connection_ack"}"#);
# }
```

The server gets each kind of `WsMessage`: a text, a ping, a pong, and a close frame, which is the last one. Tell the connection of the ping frames of the client with `WsFrame::Ping`, and of all else that shows that the client is there with `WsFrame::Alive`.

A message counts as sent when the function returns. So `write_timeout` bounds how long the client may take nothing only if that is when the client took it, or if little waits after it: give a channel room for one message. A long message is not sent in parts. Implement `WsTransport` for a server that can send a message in several frames.
