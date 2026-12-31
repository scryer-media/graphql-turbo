---
title: Limits
---

A small request can trigger many database calls or a large response. For a document limit violation, `extensions.code` identifies the [failed check](error_codes.md) and `extensions.limit` gives the configured maximum. When available, `extensions.actual` gives the measured value.

Use `RequestOptions` to bound incoming HTTP data and `SchemaBuilder` to limit work during validation and execution. The schema checks document limits before any resolver runs. A response limit can stop execution later, after a mutation has already written data. Those writes remain in effect.

## The schema

These are methods of `SchemaBuilder`, for static and dynamic schemas alike:

| Method | Default | [Safe maximum](#the-safe-maximum) | Code | What it counts |
| --- | --- | --- | --- | --- |
| `limit_depth` | none | none | `QUERY_TOO_DEEP` | Fields on the longest path from the root. |
| `limit_complexity` | none | none | `QUERY_TOO_COMPLEX` | What the fields cost, [as you set it](depth_and_complexity.md). |
| `limit_aliases` | none | none | `ALIAS_LIMIT_EXCEEDED` | The aliases of a query. |
| `limit_recursive_depth` | 32 | 32 | `RECURSION_LIMIT_EXCEEDED` | Fields with selections that are in each other. A field in a fragment is as deep as with the fragment written out. It can be 32 at most, or 256 [with `grow-stack`](#deeper-requests). |
| `limit_nested_selections` | 128 | 128 | `TOO_MANY_NESTED_SELECTIONS` | Nested selection sets, of fields, inline fragments and fragments that are spread. It can be 128 at most, or 512 [with `grow-stack`](#deeper-requests). The parser holds each definition of the document to 128 as well, or to this limit if it is larger. |
| `limit_selections` | 50,000 | 500,000 | `TOO_MANY_SELECTIONS` | The fields and fragments of the operation, or of those of a batch together. A fragment counts each time it is spread. Selections on an interface or a union count again for each type of object that the data has there. |
| `limit_document_items` | 50,000 | 1,000,000 | `TOO_MANY_DOCUMENT_ITEMS` | What the text of a document is made of, counted while it is parsed: definitions, selections, variables, arguments, directives, items of lists, fields of input objects and lists of a type. The documents that are parsed for a batch count together. |
| `limit_directives` | 32 | none | `DIRECTIVE_LIMIT_EXCEEDED` | The directives in one place: on a field, a fragment, a spread of one, a variable or the operation. |
| `limit_nested_directives` | 64 | 64 | `TOO_MANY_NESTED_DIRECTIVES` | Custom directives along a field path. Excludes `@include` and `@skip`. |
| `limit_introspection_depth` | 2 | none | `INTROSPECTION_TOO_DEEP` | Nested occurrences of `fields`, `interfaces`, `possibleTypes` and `inputFields` in an introspection query. |
| `limit_field_comparisons` | 1,000,000 | 10,000,000 | `TOO_MANY_FIELD_COMPARISONS` | Fields compared during validation because they share a response name, the values of their arguments, and the fragments that lead to them. A field that is selected on an interface counts one for each further object that [calculates its complexity](depth_and_complexity.md#the-complexity-of-a-field). If these are too many, the code is `TOO_MANY_COMPLEXITY_CALCULATIONS`. |
| `limit_validation_errors` | 100 | 100,000 | `TOO_MANY_VALIDATION_ERRORS` | The validation errors in a response. |
| `limit_input_values` | 250,000 | 10,000,000 | `TOO_MANY_INPUT_VALUES` | The input values that the resolvers of the operation, or of the batch, hold at once, beyond [what it brings itself](#input-values). A variable is read wherever it is used, and an argument for each object whose field has it. Once a resolver is done, what its arguments took is there for others again. The check of the variables and the validation count for themselves, each up to the same number. A list that is made around a single value counts as well, and so does the default of a field that an input object leaves out. An input object counts for each 64 bytes that its Rust type takes in a list, in a `Box` or as an argument. A `BigDecimal` with an exponent counts as the digits that it stands for. |
| `limit_input_reads` | 10,000,000 | 400,000,000 | `TOO_MANY_INPUT_READS` | The input values that the resolvers of the operation, or of the batch, [read in all](#input-values), also those that they hold no more. |
| `limit_execution_errors` | 10,000 | 500,000 | `TOO_MANY_EXECUTION_ERRORS` | The errors of fields in a response, or in the responses of a batch together. |
| `limit_response_bytes` | 64 MiB | 256 MiB | `RESPONSE_TOO_LARGE` | The length of a response with its errors, or of the responses of a batch together. A selection that a resolver [looks at](context.md#selection--lookahead) counts a byte too, after the first 1,048,576 of a request. If the response has room but these do not, the code is `TOO_MANY_LOOKAHEAD_SELECTIONS`. The unfinished responses of a WebSocket connection [share it](websockets.md#limits), without being refused for that. |
| `limit_waiting` | 2,048 | 2,048 | none | The fields and items of a request, or of a batch, that wait at once. This never refuses a request. While so many wait, it holds back the next field of an object or item of a list, and the response is the same. So it does while the objects among them take 128 MiB. It also bounds [the batches of a `DataLoader`](dataloader.md#when-it-loads). The operations of a WebSocket connection [share it](websockets.md#limits). |
| `limit_decoded_bytes` | 16 MiB | 4 GiB | `BAD_USER_INPUT` | The bytes that the text of one [`Bytes`](custom_scalars.md#bytes) stands for. |
| `limit_big_number_digits` | 4,096 | 1,000,000 | `BAD_USER_INPUT` | The digits of one [`BigInt` or `BigDecimal`](custom_scalars.md#numbers-of-any-size). |
| `limit_label_bytes` | 1 KiB | none | `BAD_USER_INPUT` | The bytes of the `label` of one `@defer` or `@stream`, with the feature `incremental-delivery`. It is sent for each object or list with something left, and those count for `limit_response_bytes`. |

The defaults are chosen to keep what the library holds for one request near 256 MiB. What your resolvers return or hold themselves comes on top. For larger exports or longer lists of input, raise the limit that the request reaches, and test how much memory it takes.

### Introspection

The introspection query of GraphiQL needs a `limit_depth` of 15 and a `limit_complexity` of 220. With `exempt_introspection`, what is below `__schema` and `__type` [counts for neither](depth_and_complexity.md#introspection). The other limits still hold for it.

### Input values

A request may hold more input values than `limit_input_values` says, by what it brings itself: one for each item of its document, as `limit_document_items` counts them, and the values of its variables, once. These items are there already: they were counted when the document was parsed.

Take a limit of 10 and this query, with a list of 100 numbers for `$n`:

```graphql
query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }
```

The document has 7 items: the operation, its variable, the list in the type of that, two fields and two arguments. The list counts for 101, one for itself and one for each number. So the resolvers may hold 10 + 7 + 101 = 118 values at once. If `count` waits, the first one holds 101 values, and the second is refused, as both would have 202. If it returns at once, both have their turn.

Some of what is read is of the limit in any case:

- Spaces and comments are no items, so a longer text of the query brings nothing.
- A text in the query is one item, however long it is, and counts for one value more for each 64 bytes. In a variable, all of it is what the request brings.
- An input object counts for the names of its fields, for the defaults that are filled in, and for the memory that a large one takes.

A request that has only the [hash of its query](persisted_queries.md) brings the items of that document, and so does one whose document was set with `Request::set_parsed_query` or comes from an extension. In a batch, what the requests bring is added up, once for each of them: together they may hold the limit and that.

`limit_input_values` bounds memory, and `limit_input_reads` time. A resolver that returns at once gives back what its arguments took, but the next field with the same variable reads all of it again. So a list of 100,000 items that 100 aliases take is 10,000,000 values that are read, and never more than one list at once. The values count the same way for both, and what the request brings itself comes on top of this limit too. Only an argument that is a single number, boolean, enum or short text does not count for `limit_input_reads`, as it takes no more than its field. Once a request is beyond it, each further field with a list, an object or a long text as an argument has the error, and nothing of that argument is read. Each event of a subscription may read as many again.

The default is 40 times that of `limit_input_values`. It is enough for a field that takes a list of 1,000 ids and is resolved for nearly 10,000 objects. A request that reads more, such as one whose 100 aliases take the same list of 260,000 items, is answered up to there, and its other fields have the error. Version 2.0.0 answered all of it. Raise the limit if your clients send such requests, and lower it if they send no long lists: with 1,000 ids and 1,000 objects, 1,000,000 is enough.

With [`LimitMode::SafeMax`](#the-safe-maximum) a request may read 400,000,000, which is 40 times the safe maximum of `limit_input_values`. To read that many can take 40 times as long as with the default. How much memory they take is up to `limit_input_values`.

### Depth

`limit_recursive_depth` and `limit_nested_selections` are for what a request takes of the stack. Unlike the other limits, a schema cannot be built if one of them is larger than it can be: `finish` returns `SchemaError::LimitTooLarge`.

Exceeding `limit_execution_errors` or `limit_response_bytes` stops the operation, and so does exceeding `limit_selections` with the types in the data. The response contains the limit error and omits `data`. For a subscription these limits apply per event. An affected event has `data: null` and the stream can continue.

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

## The safe maximum

A schema holds each request to its limits, which is `LimitMode::Strict`. With `LimitMode::SafeMax` a request is held to the safe maximum of each limit instead, or to what the setter says if that is more. This is for development, or for requests of people that you trust with more.

The safe maximum is not the same as no limit. It is meant to be as far as one request can go without ending the process: no panic and no stack overflow. Such a request takes much more memory than one within the defaults. It can also take long, and many of them at once can take more memory than there is. A setter that says more than the safe maximum is not lowered, and what it allows is yours to test. `limit_recursive_depth` and `limit_nested_selections` can only say more [with `grow-stack`](#deeper-requests).

A request has the mode that the first of these says:

1. A `LimitMode` in the data of the request. `Request::limit_mode` puts it there, and `BatchRequest::limit_mode` does so for all requests of a batch. The last one that is set counts.
2. A `LimitMode` in the data of its session, such as what `on_connection_init` returns for a WebSocket.
3. `SchemaBuilder::limit_mode`, which is `Strict` unless you say otherwise. A `LimitMode` that is given to `SchemaBuilder::data` does nothing.

Nothing that a client sends sets the mode. With an integration, `request_data` can put a `LimitMode` into the data of a request once you know who sent it. A batch has one mode: if any of its requests is `Strict`, all of them are.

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
    .limit_aliases(1)
    .finish()
    .unwrap();

let query = "{ a: value b: value }";
assert!(schema.execute(query).await.is_err());

let trusted = Request::new(query).limit_mode(LimitMode::SafeMax);
assert!(schema.execute(trusted).await.is_ok());
# }
```

The mode is for the limits in the table above. `limit_waiting` is what its setter says in both, as it refuses nothing, and so are the [limits of a request over HTTP](#requests-over-http) and of a connection. Set those apart from this if a body has to be larger.

## Parts that come later

These are for [`@defer` and `@stream`](query_and_mutation.md#parts-that-come-later), which need the feature `incremental-delivery`. The limits above are for all parts of an answer together. A part that goes beyond `limit_response_bytes` or `limit_execution_errors` is completed with the error and without data, and what the client has stays valid. For that, 256 bytes of `limit_response_bytes` are kept for each part that is not complete.

Two more bounds have no setting. They refuse nothing, and the client gets the same data without an error, only earlier:

- **Memory.** What is left for later is held until it is sent. While what waits in a request takes 96 MiB, which is three quarters of the 128 MiB of `limit_waiting`, nothing more is left for later. The next objects have the fields of their fragments with `@defer` at once, and the next lists all of their items. The client is not told of a part for them. The parts that it was told of before still come, and once enough of them are sent the directives work again.
- **Parts in each other.** A part can have further parts in it, to a depth of 16, with fragments and lists taken together. What is deeper comes with the last part that it is in, and the client is not told of it apart. So 17 fragments with `@defer` in each other give 16 parts, and the last of them has the fields of two. It makes no difference whether they are in one object or in objects in each other.

## What a request uses

The extension `LimitReport` adds `limits` to the extensions of a response, or of each event of a subscription. `LimitReport::always()` does so for each request, and `LimitReport::on_request()` only for those that have `ReportLimits::On` in their data or in that of their session. `ReportLimits::Off` leaves the report out.

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    extensions::{LimitReport, ReportLimits},
    *,
};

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
    .extension(LimitReport::on_request())
    .limit_mode(LimitMode::SafeMax)
    .limit_aliases(1)
    .finish()
    .unwrap();

let request = Request::new("{ a: value b: value }").data(ReportLimits::On);
let response = schema.execute(request).await;
let Value::Object(report) = &response.extensions["limits"] else {
    panic!("the report is an object");
};
assert_eq!(report["mode"], value!("SAFE_MAX"));
assert_eq!(
    report["wouldRefuse"],
    value!([{
        "limit": "ALIASES",
        "code": "ALIAS_LIMIT_EXCEEDED",
        "configured": 1,
        "used": 2,
    }])
);
# }
```

`used` has each limit that a request can be refused for, with `null` for a limit that there is none of and for a number that is not known. `wouldRefuse` has the limits of the schema that the request went beyond, which only one with `SafeMax` can. In a batch `shared` is `true`: the selections, items, input values, errors and bytes are those of its requests together so far. The input values are the most that were held at once, and the input reads all that were read.

A request that is refused before it runs has the limit in its error, and no report. The report tells whoever reads the response how far a request can go, so leave it to development or to people who may know that. To count in your own way, implement `Extension::limits_used`.

## Fixed limits

No setting changes these:

| What | Most | Error |
| --- | --- | --- |
| Lists and objects in each other in a value of a document | 127 | `RECURSION_LIMIT_EXCEEDED` |
| Lists in each other in the type of a variable | 128 | `RECURSION_LIMIT_EXCEEDED` |
| Lists and objects in each other in the JSON of a request, with the request itself | 127 | 400 `INVALID_JSON` |

## Requests over HTTP

These are methods of `http::RequestOptions`, which the integrations take:

| Method | Default | Status and code | What it counts |
| --- | --- | --- | --- |
| `max_json_size` | 16 MiB | 413 `PAYLOAD_TOO_LARGE` | The bytes of the JSON after decompression. Also those of a message over a WebSocket. |
| `max_json_values` | 250,000 | 413 `TOO_MANY_JSON_VALUES` | The values in the variables and extensions of a body. |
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

`http::MultipartResponseOptions` has the times of a response in parts, which `RequestOptions::multipart_response` takes. [Responses in parts](http_requests.md#responses-in-parts) says what they do. `None` turns one off:

| Method | Default | What it bounds |
| --- | --- | --- |
| `write_timeout` | 30 seconds | How long a client can take nothing of what it is sent. |
| `keepalive_interval` | 30 seconds | How long nothing is sent, so that a client that is gone is noticed. |

The limits of a connection are on the page of [WebSockets](websockets.md#limits). It has 200 operations at once, and 10,000 with `LimitMode::SafeMax`.

## Stack and memory

The fields of a query are futures inside of each other, so a deep query takes stack. An extension with `resolve` runs around every field, so each one adds to what every level takes, about as much as a level takes without it. Fragments take stack only while the document is read and checked. A build without optimisations takes several times as much of it as a release build. `limit_recursive_depth`, `limit_nested_directives` and `limit_depth` bound it. The first one cannot be more than 32, which a thread of 2 MiB has room for with one such extension, also in a build without optimisations. That is what a thread of `tokio` has, unless `thread_stack_size` of its runtime says otherwise. With more such extensions, smaller threads or a larger `limit_nested_directives`, test a query as deep as they allow on a thread with the stack of your server. A stack that is not enough ends the whole process.

### Deeper requests

With the feature `grow-stack` a request that has little stack left gets more of it, 4 MiB at a time, for as long as it needs that. `limit_recursive_depth` can then be up to 256 and `limit_nested_selections` up to 512. The defaults and the safe maximum are the same with the feature as without it, and so are the results.

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", features = ["grow-stack"] }
```

The feature builds the crate `stacker`, which has some assembly and needs a C compiler. On WebAssembly, and on processors that `stacker` has no code for, the feature does nothing and the limits stay at 32 and 128.

If the system cannot give another stack segment, the request panics. Where it commits memory strictly, or limits the address space of the process tightly, allow for 8 MiB per worker thread.

What a resolver calls itself has at least 768 KiB of stack minus what the request takes for one level. A request can still use up a stack in one place: many custom directives on one field, or many extensions with `resolve`, are all within one level. The JSON of a response is as deep as the request, and deeper for lists: many programs read 128 levels at most, and so do `Response::data` as a `Value` and serializing a `Response` with `serde`. `Response::to_json` and the integrations write any depth. A deep request can also have deep errors, as each error has its path: `limit_execution_errors` bounds how many there are.

A value in the variables takes more memory than its text: up to some 180 bytes for a small one. `max_json_values` bounds that for one request. Multiply it by the number of requests that you let in at once, which is not a setting of this library: use a layer of your web server.
