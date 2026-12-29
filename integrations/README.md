# Integrations for graphql-turbo

This directory provides various integrations for `graphql-turbo` to various crates in the ecosystem.

## Requirements for an HTTP integration

An integration converts the types of its server, and nothing else. What a request may be, the
protocols, the limits, the timers and the headers of a response are in `graphql-turbo`, so that all
servers behave the same. An integration has no queue, no timer and no limit of its own. If its
server forces a difference, the documentation says so.

- Requests over HTTP:
	1. Get the `graphql_turbo::http::RequestOptions` that the application has set, or their default.
	1. Make a `graphql_turbo::http::RequestHead` of the method, the query string and all headers, with
	   the authority of the URI and the version of HTTP. Give it to
	   `graphql_turbo::http::IncomingRequest::new`, with the options, the
	   `graphql_turbo::runtime::Runtime` of the server and a function that returns the body. If the
	   server reads the rest of a body that is dropped itself, set `RequestHead::refused_body`.
	1. An error of the body that is not one of the connection is `ParseRequestError::BodyTooLarge`, if
	   a layer in front has a limit, or `ParseRequestError::InvalidBodyEncoding`, if it cannot be
	   decompressed.
	1. In an extractor, call `IncomingRequest::single` or `batch`. In a handler, call `respond`
	   with the function that puts data of the server into a request, and send what it returns. Ask a body that is a stream for its next piece only when
	   there is room for it, as the time that a client has to take a piece goes by that.
	1. Send a `RequestRefusal` with `RequestRefusal::to_http`.
	1. Send a `graphql_turbo::BatchResponse` of a handler with `BatchResponse::into_http`.
- GraphQL over WebSockets:
	1. Call `graphql_turbo::http::WebSocketOptions::accept` with the head of the request. It checks the
	   origin and chooses the protocol. Answer with `WebSocketRefusal::to_http` if it refuses.
	1. Tell the server the protocol and the `max_frame_size` of the `AcceptedWebSocket`, and its `max_message_size` if the server puts the frames of a message together.
	1. Implement `graphql_turbo::http::WsTransport` for the socket of the server. It sends what it is
	   given: a long message comes in parts, each of which is a frame.
	1. Make a `graphql_turbo::http::WebSocketConnection` of the `AcceptedWebSocket`, and run what its
	   `serve` returns until it ends. If the server has the socket only later, the transport waits
	   for it.

`tests/any_server.rs` and `tests/any_server_http.rs` have such a server that is only in memory, and
test there what is the same for all. The tests of an integration are for its conversions.

## Integration Status

- **Actix-web**: Complete integration.
- **Axum**: Complete integration. 
