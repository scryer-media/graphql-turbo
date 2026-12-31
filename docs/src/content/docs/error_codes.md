---
title: Error codes
---

On the wire, read `errors[].extensions.code`. In Rust, match the `ErrorCode` variant. Both let you handle library errors without parsing a message that can change.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ price }").await;
assert_eq!(response.errors[0].code, Some(ErrorCode::ValidationFailed));
assert_eq!(ErrorCode::ValidationFailed.as_str(), "GRAPHQL_VALIDATION_FAILED");
assert_eq!(ErrorCode::from_wire("QUERY_TOO_DEEP"), Some(ErrorCode::QueryTooDeep));
# }
```

`ErrorCode::ALL` has all of them. An error of a resolver has a code only if the resolver [sets one](error_extensions.md).

The status is that of a request that is refused as a whole. A request that was executed has status 200, whatever errors its fields have. [HTTP requests](http_requests.md#status-and-content-type) has the rules, and the option that sends 200 for all.

## Documents

| Code | Status | Cause |
| --- | --- | --- |
| `GRAPHQL_PARSE_FAILED` | 400 | The query is not a GraphQL document. |
| `GRAPHQL_VALIDATION_FAILED` | 422 | The query does not fit the schema. |
| `OPERATION_RESOLUTION_FAILURE` | 422 | The document has no operation of the name that the request asks for, or has several and the request names none. |
| `OPERATION_NOT_SUPPORTED` | 422 | The schema or the transport has no operations of this type. |
| `INTROSPECTION_DISABLED` | 422 | The server does not answer questions about its schema. It is an error of the field `__schema` or `__type`, so the status is 200 in most cases. |

## Values

| Code | Status | Cause |
| --- | --- | --- |
| `BAD_USER_INPUT` | 422 | A value is not one of its type, or a `custom` validator refused it. |
| `VALUE_TOO_LARGE`, `VALUE_TOO_SMALL`, `VALUE_NOT_MULTIPLE` | 422 | The validators `maximum`, `minimum` and `multiple_of`. |
| `VALUE_TOO_LONG`, `VALUE_TOO_SHORT` | 422 | The validators of the length of a text. |
| `TOO_MANY_ITEMS`, `TOO_FEW_ITEMS` | 422 | The validators `max_items` and `min_items`. |
| `VALUE_PATTERN_MISMATCH` | 422 | The validator `regex`. |

A validator runs with its field, so its error is that of a field, and the response has status 200 for it. [Scalars](scalars.md#a-value-that-is-refused) has the extensions of these errors.

## Limits

All but `TOO_MANY_FRAGMENT_VISITS` have the `limit` in their extensions. [Limits](limits.md) has the settings.

| Code | Status | Setting |
| --- | --- | --- |
| `QUERY_TOO_DEEP` | 422 | `limit_depth` |
| `QUERY_TOO_COMPLEX` | 422 | `limit_complexity` |
| `RECURSION_LIMIT_EXCEEDED` | 422 | `limit_recursive_depth`. Also a value or a type in the document that is [nested deeper](limits.md#fixed-limits) than the parser reads, without a `limit` |
| `TOO_MANY_NESTED_SELECTIONS` | 422 | `limit_nested_selections` |
| `ALIAS_LIMIT_EXCEEDED` | 422 | `limit_aliases` |
| `DIRECTIVE_LIMIT_EXCEEDED` | 422 | `limit_directives` |
| `TOO_MANY_NESTED_DIRECTIVES` | 422 | `limit_nested_directives` |
| `TOO_MANY_SELECTIONS` | 422 | `limit_selections` |
| `TOO_MANY_DOCUMENT_ITEMS` | 422 | `limit_document_items` |
| `INTROSPECTION_TOO_DEEP` | 422 | `limit_introspection_depth` |
| `TOO_MANY_VALIDATION_ERRORS` | 422 | `limit_validation_errors` |
| `TOO_MANY_FIELD_COMPARISONS` | 422 | `limit_field_comparisons` |
| `TOO_MANY_COMPLEXITY_CALCULATIONS` | 422 | `limit_field_comparisons`, for the objects that calculate the complexity of fields on interfaces |
| `TOO_MANY_FRAGMENT_VISITS` | 422 | None. The operations of a document go through the fragments that they share too often. What is allowed grows with the document. |
| `TOO_MANY_INPUT_VALUES` | 422 | `limit_input_values` |
| `TOO_MANY_INPUT_READS` | 422 | `limit_input_reads` |
| `TOO_MANY_EXECUTION_ERRORS` | 422 | `limit_execution_errors` |
| `RESPONSE_TOO_LARGE` | 422 | `limit_response_bytes` |
| `TOO_MANY_LOOKAHEAD_SELECTIONS` | 422 | `limit_response_bytes`, for the selections that resolvers look at |
| `BATCH_TOO_LARGE` | 422 | `max_batch_size` |
| `TOO_MANY_OPERATIONS` | — | `max_operations` of the `WebSocketOptions` |
| `OPERATIONS_TOO_LARGE` | — | `max_operations_size` of the `WebSocketOptions` |
| `TOO_MANY_SUBSCRIPTION_TOPICS` | — | `max_topics` of the `SharedOptions` |
| `SUBSCRIPTION_LAGGED` | — | The capacity in the `SharedOptions`, with `Lag::End` |
| `SUBSCRIPTION_CLOSED` | — | None. The application closed the hub of a [shared subscription](subscription.md#one-event-for-many-subscribers). |

## Guards

The library never returns these by itself. A [guard](field_guard.md) or a resolver of yours does, and clients of Apollo Server know the names.

| Code | Status | Cause |
| --- | --- | --- |
| `UNAUTHENTICATED` | 400 | The server does not know who the client is. |
| `FORBIDDEN` | 400 | The server knows who the client is, and it may not have what it asks for. |

The error of a guard is that of a field, so the response has status 200 for it. The 400 is for an extension that refuses the whole request, as it is for an error without a code.

## HTTP

| Code | Status | Cause |
| --- | --- | --- |
| `INVALID_JSON` | 400 | The body, or the variables or the extensions in the URL, are not JSON. |
| `BAD_REQUEST` | 422 | The body is JSON, but no GraphQL request. |
| `BODY_NOT_RECEIVED` | 400 | The body did not arrive as a whole. |
| `BATCH_NOT_SUPPORTED` | 422 | The server takes no list of requests here. |
| `METHOD_NOT_ALLOWED` | 405 | The method is not one for this request. The header `Allow` has those that are. |
| `UNSUPPORTED_MEDIA_TYPE` | 415 | The server does not read this content type. |
| `UNSUPPORTED_CONTENT_ENCODING` | 415 | The body is compressed, and nothing in front of the handler decodes it. |
| `INVALID_BODY_ENCODING` | 400 | The body is not encoded the way its headers say. |
| `NOT_ACCEPTABLE` | 406 | The client accepts no content type that the server answers with. |
| `PREFLIGHT_REQUIRED` | 400 | Any web page could have made a browser send the request. |
| `PAYLOAD_TOO_LARGE` | 413 | The JSON or a file is too large. |
| `TOO_MANY_JSON_VALUES` | 413 | The JSON has more values than `max_json_values` allows. |
| `SERVER_SHUTTING_DOWN` | 503 | The server [stops](websockets.md#when-the-server-stops), and the operation came over a WebSocket or from a client that takes the events of a subscription in parts. The last part of a subscription, or of a query with `@defer` or `@stream`, has it as well, with the status 200. |

## Uploads

| Code | Status | Cause |
| --- | --- | --- |
| `UPLOAD_MALFORMED` | 400 | The multipart body, or the map of its files, is malformed. |
| `UPLOAD_MISSING_FILE` | 400 | A file that the map names is not there. |
| `UPLOAD_UNMAPPED_FILE` | 400 | The map does not name a file that is there. |
| `UPLOAD_DUPLICATE_PART` | 400 | A part is there twice, or the map names it twice. |
| `UPLOAD_LIMIT_EXCEEDED` | 413 | There are too many files, parts or headers. |
| `UPLOAD_ENCODING_NOT_SUPPORTED` | 400 | The server does not decode the `Content-Transfer-Encoding` of a part. |
| `UPLOAD_STORAGE_FAILED` | 500 | The server could not store the files. The client can send the request again. |

## Persisted queries

| Code | Status | Cause |
| --- | --- | --- |
| `PERSISTED_QUERY_NOT_FOUND` | 200 | The hash is unknown. The client sends the text with it. The status is 422 with `RequestOptions::persisted_query_status(true)`. |
| `PERSISTED_QUERY_NOT_SUPPORTED` | 200 | The server has no persisted queries, and there is no text. The same option makes it 422. |
| `PERSISTED_QUERY_HASH_MISMATCH` | 400 | The hash is not the one of the text. |
| `PERSISTED_QUERY_INVALID` | 400 | What the request says about its persisted query is malformed. |
| `PERSISTED_QUERY_NOT_IN_LIST` | 422 | The query is not in the list of the server. |

## The server

| Code | Status | Cause |
| --- | --- | --- |
| `INTERNAL_SERVER_ERROR` | 500 | The server is at fault, not the request. |
| `DATA_NOT_LOADED` | 500 | A `DataLoader` ended without a result. |
| `SHARED_EVENT_FAILED` | — | A resolver panicked for an event of a [shared subscription](subscription.md#one-event-for-many-subscribers), or its task was dropped. The subscription goes on. |
| `SUBSCRIPTION_NOT_SHARED` | — | A field without `#[graphql(shared)]` returned a stream of a hub with the options [`distinct` or `report_skipped`](subscription.md#only-the-newest-events), which are only for shared fields. The subscription ends. |
| `SCHEMA_ONLY` | 501 | The program was built [without the resolvers](sdl_export.md#a-build-without-the-resolvers). |
