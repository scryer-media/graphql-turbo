# Integrations for graphql-turbo

This directory provides various integrations for `graphql-turbo` to various crates in the ecosystem.

## Requirements for an HTTP integration

This is a list of criteria for HTTP integrations with `graphql-turbo` in order to make sure all
integrations are implemented consistently.

Integrations may provide additional functionality to better integrate with the specific library, but
they must all internally use the below functions.

- Conversion from HTTP library's request to `graphql_turbo::BatchRequest`:
	1. Get the `graphql_turbo::http::RequestOptions` that the application has set, or their default.
	1. Call `graphql_turbo::http::response_format` with all values of the `Accept` header. It tells
	   the content type of the response, or refuses a client that takes neither.
	1. Call `graphql_turbo::http::check_request` with the method and all headers. It tells where the
	   GraphQL request is, and refuses what browsers send without asking the server first, and a
	   body that is still compressed.
	1. If it is in the query string, return what `graphql_turbo::http::parse_query_string` makes of it.
	1. If it is a JSON body, give each piece of it to a `graphql_turbo::http::JsonBody` and return what
	   `JsonBody::parse` makes of it.
	1. If it is a multipart body, call `graphql_turbo::http::receive_batch_body` with the `Content-Type`
	   header, the body and the options.
	1. An error of the body that is not one of the connection is
	   an `io::Error::other` of `ParseRequestError::BodyTooLarge`, if a layer in front has a limit,
	   or of `ParseRequestError::InvalidBodyEncoding`, if it cannot be decompressed.
	1. Set the content type of the response with `BatchRequest::response_format`.
	1. Convert any `ParseRequestError` to a GraphQL response with `RequestRefusal::to_response`, and
	   that one to a response as below.
- Conversion from HTTP library's request to `graphql_turbo::Request`:
	1. Call the above function with `RequestOptions::allow_batch(false)`.
	1. Call `BatchRequest::into_single` on the result.
	1. Convert all errors as above.
- Conversion from `graphql_turbo::BatchResponse` to HTTP library's response:
	1. Create a response with the status of `BatchResponse::http_status`, and the headers of
	   `BatchResponse::http_headers`.
	1. Set the header `Cache-Control` to `BatchResponse::cache_control_header`, if there is one. If
	   the GraphQL response is ok, `Vary: Accept` goes with it.
	1. Set the response's body to the GraphQL response serialized as JSON, also setting the
	   `Content-Type` header to `BatchResponse::content_type`.
- GraphQL over websocket support:
	1. Create an `graphql_turbo::http::WebSocket` using `graphql_turbo::http::WebSocket::new`.
	1. Set a `connection_init_timeout`, by default `DEFAULT_CONNECTION_INIT_TIMEOUT`.
	1. Support the basics of the websocket protocol:
		- Respond to ping messages with pong messages.
		- Treat continuation messages identically to data messages.
	1. Stream all websocket messages that send data (bytes/text/continuations) to the
	   `graphql_turbo::http::WebSocket`.
	1. Convert all text messages to websocket text messages, and close the connection with the code
	   and the reason of a close message.

## Integration Status

- **Actix-web**: Complete integration.
- **Axum**: Complete integration. 
