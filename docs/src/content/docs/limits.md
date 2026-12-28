---
title: Limits
---

A small request can trigger many database calls or a large response. For a document limit violation, `extensions.code` identifies the [failed check](error_codes.md) and `extensions.limit` gives the configured maximum. When available, `extensions.actual` gives the measured value.

Use `RequestOptions` to bound incoming HTTP data and `SchemaBuilder` to limit work during validation and execution. The schema checks document limits before any resolver runs. A response limit can stop execution later, after a mutation has already written data. Those writes remain in effect.

## The schema

These are methods of `SchemaBuilder`, for static and dynamic schemas alike:

| Method | Default | Code | What it counts |
| --- | --- | --- | --- |
| `limit_depth` | none | `QUERY_TOO_DEEP` | Fields on the longest path from the root. |
| `limit_complexity` | none | `QUERY_TOO_COMPLEX` | What the fields cost, [as you set it](depth_and_complexity.md). |
| `limit_aliases` | none | `ALIAS_LIMIT_EXCEEDED` | The aliases of a query. |
| `limit_recursive_depth` | 32 | `RECURSION_LIMIT_EXCEEDED` | Nested selection sets, including those in fragments. |
| `limit_selections` | 250,000 | `TOO_MANY_SELECTIONS` | The fields and fragments of the operation, or of those of a batch together. A fragment counts each time it is spread. |
| `limit_document_items` | 250,000 | `TOO_MANY_DOCUMENT_ITEMS` | What the text of a document is made of, counted while it is parsed: definitions, selections, variables, arguments, directives, items of lists, fields of input objects and lists of a type. The documents that are parsed for a batch count together. |
| `limit_directives` | 32 | `DIRECTIVE_LIMIT_EXCEEDED` | The directives in one place: on a field, a fragment, a spread of one, a variable or the operation. |
| `limit_nested_directives` | 64 | `TOO_MANY_NESTED_DIRECTIVES` | Custom directives along a field path. Excludes `@include` and `@skip`. |
| `limit_introspection_depth` | 2 | `INTROSPECTION_TOO_DEEP` | Nested occurrences of `fields`, `interfaces`, `possibleTypes` and `inputFields` in an introspection query. |
| `limit_field_comparisons` | 1,000,000 | `TOO_MANY_FIELD_COMPARISONS` | Fields compared during validation because they share a response name, the values of their arguments, and the fragments that lead to them. A field that is selected on an interface counts one for each further object that [calculates its complexity](depth_and_complexity.md#the-complexity-of-a-field). If these are too many, the code is `TOO_MANY_COMPLEXITY_CALCULATIONS`. |
| `limit_validation_errors` | 100 | `TOO_MANY_VALIDATION_ERRORS` | The validation errors in a response. |
| `limit_input_values` | 10,000,000 | `TOO_MANY_INPUT_VALUES` | The input values that the operation, or the batch, reads and does not have itself: a variable is read wherever it is used, and an argument for each object whose field has it. A list that is made around a single value counts as well, and so does the default of a field that an input object leaves out. A `BigDecimal` with an exponent counts as the digits that it stands for. |
| `limit_execution_errors` | 100,000 | `TOO_MANY_EXECUTION_ERRORS` | The errors of fields in a response, or in the responses of a batch together. |
| `limit_response_bytes` | 256 MiB | `RESPONSE_TOO_LARGE` | The length of a response with its errors, or of the responses of a batch together. A selection that a resolver [looks at](context.md#selection--lookahead) counts a byte too, after the first 1,048,576 of a request. If the response has room but these do not, the code is `TOO_MANY_LOOKAHEAD_SELECTIONS`. |
| `limit_waiting` | 16,384 | none | The fields and items of a request, or of a batch, that wait at once. This never refuses a request. While so many wait, it holds back the next field of an object or item of a list, and the response is the same. It also bounds [the batches of a `DataLoader`](dataloader.md#when-it-loads). |
| `limit_decoded_bytes` | 16 MiB | `BAD_USER_INPUT` | The bytes that the text of one [`Bytes`](custom_scalars.md#bytes) stands for. |
| `limit_big_number_digits` | 4,096 | `BAD_USER_INPUT` | The digits of one [`BigInt` or `BigDecimal`](custom_scalars.md#numbers-of-any-size). |

Exceeding `limit_execution_errors` or `limit_response_bytes` stops the operation. The response contains the limit error and omits `data`. For a subscription these limits apply per event. An affected event has `data: null` and the stream can continue.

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
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(10)
    .limit_complexity(1_000)
    .limit_aliases(1)
    .limit_response_bytes(8 * 1024 * 1024)
    .finish()
    .unwrap();

let response = schema.execute("{ a: value b: value }").await;
assert_eq!(response.errors[0].sent_code().as_deref(), Some("ALIAS_LIMIT_EXCEEDED"));
# }
```

Set depth and complexity limits to match the cost of your fields. If you control every client, a [query allowlist](persisted_queries.md#a-list-of-queries) can also restrict which documents run. Keep input limits in place because variables can still vary.

## Requests over HTTP

These are methods of `http::RequestOptions`, which the integrations take:

| Method | Default | Status and code | What it counts |
| --- | --- | --- | --- |
| `max_json_size` | 16 MiB | 413 `PAYLOAD_TOO_LARGE` | The bytes of the JSON after decompression. Also those of a message over a WebSocket. |
| `max_json_values` | 1,000,000 | 422 `TOO_MANY_INPUT_VALUES` | The values in the variables and extensions of a body. |
| `max_batch_size` | 1,000 | 422 `BATCH_TOO_LARGE` | The requests of a batch. `allow_batch(false)` refuses all batches. |

`http::MultipartOptions` has those for uploads. `RequestOptions::multipart` takes them:

| Method | Default | What it counts |
| --- | --- | --- |
| `max_file_size` | 256 MiB | The bytes of one file, and of every other part. The parts with JSON also have the limit `max_json_size`. |
| `max_num_files` | 64 | The files of a request. |
| `max_upload_size` | 1 GiB | The bytes of all files of a request together. |
| `max_upload_memory` | 64 MiB | The bytes of all files that are kept in memory, which is without the feature `tempfile`. |
| `max_num_parts` | 10,000 | The parts of the body. |
| `max_num_headers`, `max_header_size` | 64, 64 KiB | The headers of one part. |
| `max_name_length` | 4 KiB | The name of a part. |
| `max_num_map_entries`, `max_num_map_paths` | 10,000 each | The entries of the `map`, and the paths in it. |

The first four take `None` for no limit. A request that is too large has the code `PAYLOAD_TOO_LARGE`, and one with too many files, parts or headers `UPLOAD_LIMIT_EXCEEDED`.

The limits of a connection are on the page of [WebSockets](websockets.md#limits).

## Stack and memory

The levels of a query are futures inside of each other, so a deep query takes stack. A build without optimisations takes several times as much of it as a release build. `limit_recursive_depth`, `limit_nested_directives` and `limit_depth` bound it. Raise the first two only together with a test that runs a query as deep as they allow, on a thread with the stack of your server: a thread of `tokio` has 2 MiB, unless `thread_stack_size` of its runtime says more. A stack that is not enough ends the whole process.

A value in the variables takes more memory than its text: up to some 180 bytes for a small one. `max_json_values` bounds that for one request. Multiply it by the number of requests that you let in at once, which is not a setting of this library: use a layer of your web server.
