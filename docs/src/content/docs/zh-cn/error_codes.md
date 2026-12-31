---
title: 错误码
---

客户端读取 `errors[].extensions.code`，Rust 代码匹配 `ErrorCode` 变体。两种方式都可以避免解析措辞可能变化的错误消息。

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

`ErrorCode::ALL` 包含所有错误码。Resolver 的错误只有在 Resolver [设置了错误码](error_extensions.md)时才有。

表中的状态是整个请求被拒绝时的状态。已经执行的请求无论字段有什么错误，状态都是 200。规则以及对所有请求都发送 200 的选项见 [HTTP 请求](http_requests.md#状态和内容类型)。

## 文档

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `GRAPHQL_PARSE_FAILED` | 400 | 查询不是 GraphQL 文档。 |
| `GRAPHQL_VALIDATION_FAILED` | 422 | 查询与模式不符。 |
| `OPERATION_RESOLUTION_FAILURE` | 422 | 文档中没有请求所指定名称的操作，或者有多个操作而请求没有指定名称。 |
| `OPERATION_NOT_SUPPORTED` | 422 | 模式或传输方式没有这种类型的操作。 |
| `INTROSPECTION_DISABLED` | 422 | 服务端不回答关于其模式的问题。它是字段 `__schema` 或 `__type` 的错误，因此多数情况下状态是 200。 |

## 值

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `BAD_USER_INPUT` | 422 | 值不属于它的类型，或者被 `custom` 校验器拒绝。 |
| `VALUE_TOO_LARGE`、`VALUE_TOO_SMALL`、`VALUE_NOT_MULTIPLE` | 422 | 校验器 `maximum`、`minimum` 和 `multiple_of`。 |
| `VALUE_TOO_LONG`、`VALUE_TOO_SHORT` | 422 | 文本长度的校验器。 |
| `TOO_MANY_ITEMS`、`TOO_FEW_ITEMS` | 422 | 校验器 `max_items` 和 `min_items`。 |
| `VALUE_PATTERN_MISMATCH` | 422 | 校验器 `regex`。 |

校验器与它的字段一起运行，所以它的错误是字段的错误，响应的状态是 200。这些错误的扩展见[标量](scalars.md#被拒绝的值)。

## 限制

除 `TOO_MANY_FRAGMENT_VISITS` 外，它们的扩展中都有 `limit`。设置见[限制](limits.md)。

| 错误码 | 状态 | 设置 |
| --- | --- | --- |
| `QUERY_TOO_DEEP` | 422 | `limit_depth` |
| `QUERY_TOO_COMPLEX` | 422 | `limit_complexity` |
| `RECURSION_LIMIT_EXCEEDED` | 422 | `limit_recursive_depth`。文档中的值或类型的[嵌套过深](limits.md#固定的限制)、解析器无法读取时也是如此，此时没有 `limit` |
| `TOO_MANY_NESTED_SELECTIONS` | 422 | `limit_nested_selections` |
| `ALIAS_LIMIT_EXCEEDED` | 422 | `limit_aliases` |
| `DIRECTIVE_LIMIT_EXCEEDED` | 422 | `limit_directives` |
| `TOO_MANY_NESTED_DIRECTIVES` | 422 | `limit_nested_directives` |
| `TOO_MANY_SELECTIONS` | 422 | `limit_selections` |
| `TOO_MANY_DOCUMENT_ITEMS` | 422 | `limit_document_items` |
| `INTROSPECTION_TOO_DEEP` | 422 | `limit_introspection_depth` |
| `TOO_MANY_VALIDATION_ERRORS` | 422 | `limit_validation_errors` |
| `TOO_MANY_FIELD_COMPARISONS` | 422 | `limit_field_comparisons` |
| `TOO_MANY_COMPLEXITY_CALCULATIONS` | 422 | `limit_field_comparisons`，针对计算接口字段复杂度的对象 |
| `TOO_MANY_FRAGMENT_VISITS` | 422 | 无。文档中的操作过多地遍历它们共用的片段。允许的数量随文档大小增长。 |
| `TOO_MANY_INPUT_VALUES` | 422 | `limit_input_values` |
| `TOO_MANY_EXECUTION_ERRORS` | 422 | `limit_execution_errors` |
| `RESPONSE_TOO_LARGE` | 422 | `limit_response_bytes` |
| `TOO_MANY_LOOKAHEAD_SELECTIONS` | 422 | `limit_response_bytes`，针对 resolver 查看的选择 |
| `BATCH_TOO_LARGE` | 422 | `max_batch_size` |
| `TOO_MANY_OPERATIONS` | — | `WebSocketOptions` 的 `max_operations` |
| `OPERATIONS_TOO_LARGE` | — | `WebSocketOptions` 的 `max_operations_size` |
| `TOO_MANY_SUBSCRIPTION_TOPICS` | — | `SharedOptions` 的 `max_topics` |
| `SUBSCRIPTION_LAGGED` | — | `SharedOptions` 中的容量，使用 `Lag::End` 时 |

## HTTP

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `INVALID_JSON` | 400 | 正文，或者 URL 中的变量或扩展，不是 JSON。 |
| `BAD_REQUEST` | 422 | 正文是 JSON，但不是 GraphQL 请求。 |
| `BODY_NOT_RECEIVED` | 400 | 正文没有完整到达。 |
| `BATCH_NOT_SUPPORTED` | 422 | 服务端在这里不接受请求的列表。 |
| `METHOD_NOT_ALLOWED` | 405 | 这个请求不能使用这种方法。响应头 `Allow` 列出可以使用的方法。 |
| `UNSUPPORTED_MEDIA_TYPE` | 415 | 服务端不读取这种内容类型。 |
| `UNSUPPORTED_CONTENT_ENCODING` | 415 | 正文经过压缩，而处理函数前面没有任何东西解码它。 |
| `INVALID_BODY_ENCODING` | 400 | 正文的编码与它的头所说的不符。 |
| `NOT_ACCEPTABLE` | 406 | 客户端不接受服务端用来回答的任何内容类型。 |
| `PREFLIGHT_REQUIRED` | 400 | 任何网页都可能让浏览器发送了这个请求。 |
| `PAYLOAD_TOO_LARGE` | 413 | JSON 或某个文件太大。 |
| `TOO_MANY_JSON_VALUES` | 413 | JSON 中的值多于 `max_json_values` 所允许的数量。 |
| `SERVER_SHUTTING_DOWN` | 503 | 服务器正在[停止](websockets.md#服务器停止时)，而操作来自 WebSocket 或分部分接收订阅事件的客户端。订阅的最后一个部分，以及带有 `@defer` 或 `@stream` 的查询的最后一个部分也有此错误码，状态为 200。 |

## 上传

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `UPLOAD_MALFORMED` | 400 | multipart 正文或其文件的 map 格式有误。 |
| `UPLOAD_MISSING_FILE` | 400 | map 中写明的文件不存在。 |
| `UPLOAD_UNMAPPED_FILE` | 400 | map 中没有写明一个存在的文件。 |
| `UPLOAD_DUPLICATE_PART` | 400 | 某个部分出现了两次，或者 map 写明了它两次。 |
| `UPLOAD_LIMIT_EXCEEDED` | 413 | 文件、部分或头过多。 |
| `UPLOAD_ENCODING_NOT_SUPPORTED` | 400 | 服务端不解码某个部分的 `Content-Transfer-Encoding`。 |
| `UPLOAD_STORAGE_FAILED` | 500 | 服务端无法保存文件。客户端可以重新发送请求。 |

## 持久化查询

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `PERSISTED_QUERY_NOT_FOUND` | 200 | 哈希未知。客户端把文本和它一起发送。使用 `RequestOptions::persisted_query_status(true)` 时状态是 422。 |
| `PERSISTED_QUERY_NOT_SUPPORTED` | 200 | 服务端没有持久化查询，并且请求中没有文本。同一选项使它为 422。 |
| `PERSISTED_QUERY_HASH_MISMATCH` | 400 | 哈希不是该文本的哈希。 |
| `PERSISTED_QUERY_INVALID` | 400 | 请求中关于持久化查询的内容格式有误。 |
| `PERSISTED_QUERY_NOT_IN_LIST` | 422 | 查询不在服务端的列表中。 |

## 服务端

| 错误码 | 状态 | 原因 |
| --- | --- | --- |
| `INTERNAL_SERVER_ERROR` | 500 | 错误在于服务端，而不是请求。 |
| `DATA_NOT_LOADED` | 500 | `DataLoader` 没有结果就结束了。 |
| `SCHEMA_ONLY` | 501 | 程序是[不带 Resolver](sdl_export.md#不带-resolver-的构建) 构建的。 |
