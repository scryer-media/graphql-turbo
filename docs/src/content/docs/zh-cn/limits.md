---
title: 限制
---

小请求也可能触发大量数据库调用或生成很大的响应。文档超限时，`extensions.code` 标识[未通过的检查](error_codes.md)，`extensions.limit` 给出配置的上限。如果能确定实际值，`extensions.actual` 会给出该值。

用 `RequestOptions` 限制传入的 HTTP 数据，用 `SchemaBuilder` 限制校验和执行阶段的工作量。模式会在运行任何 Resolver 之前检查文档限制。响应超限可能在变更已写入数据后才中止执行，已完成的写入仍然有效。

## 模式

以下是 `SchemaBuilder` 的方法，静态模式和动态模式都有：

| 方法 | 默认值 | 错误码 | 计算什么 |
| --- | --- | --- | --- |
| `limit_depth` | 无 | `QUERY_TOO_DEEP` | 从根开始的最长路径上的字段数。 |
| `limit_complexity` | 无 | `QUERY_TOO_COMPLEX` | 字段的代价，[由你设置](depth_and_complexity.md)。 |
| `limit_aliases` | 无 | `ALIAS_LIMIT_EXCEEDED` | 查询中的别名。 |
| `limit_recursive_depth` | 32 | `RECURSION_LIMIT_EXCEEDED` | 嵌套选择集的层数，包括片段中的选择集。 |
| `limit_selections` | 250,000 | `TOO_MANY_SELECTIONS` | 操作的字段和片段，或者一个批量请求中所有操作的总数。片段每展开一次就计算一次。 |
| `limit_document_items` | 250,000 | `TOO_MANY_DOCUMENT_ITEMS` | 文档文本的组成部分，在解析时计算：定义、选择、变量、参数、指令、列表的元素、输入对象的字段和类型中的列表。为一个批量请求解析的文档一起计算。 |
| `limit_directives` | 32 | `DIRECTIVE_LIMIT_EXCEEDED` | 一处的指令：字段、片段、片段的展开、变量或操作上的指令。 |
| `limit_nested_directives` | 64 | `TOO_MANY_NESTED_DIRECTIVES` | 字段路径上的自定义指令数，不包括 `@include` 和 `@skip`。 |
| `limit_introspection_depth` | 2 | `INTROSPECTION_TOO_DEEP` | 内省查询中 `fields`、`interfaces`、`possibleTypes` 和 `inputFields` 列表的嵌套层数。 |
| `limit_field_comparisons` | 1,000,000 | `TOO_MANY_FIELD_COMPARISONS` | 校验时因响应名称相同而需要比较的字段、其参数的值，以及通向这些字段的片段。在接口上选择的字段，每多一个计算其复杂度的对象就计一次；因这类对象过多而超限时，错误码为 `TOO_MANY_COMPLEXITY_CALCULATIONS`。 |
| `limit_validation_errors` | 100 | `TOO_MANY_VALIDATION_ERRORS` | 响应中的校验错误。 |
| `limit_input_values` | 10,000,000 | `TOO_MANY_INPUT_VALUES` | 操作或批量请求读取的、不是写在它自身之中的输入值：变量每使用一次就读取一次，参数则为每个带有该参数的字段所在的对象读取一次。为单个值补上的列表也计算在内，输入对象省略的字段所用的默认值同样计算在内。带指数的 `BigDecimal` 按展开后的位数计算。 |
| `limit_execution_errors` | 100,000 | `TOO_MANY_EXECUTION_ERRORS` | 一个响应中字段的错误，或者一个批量请求的所有响应中的总数。 |
| `limit_response_bytes` | 256 MiB | `RESPONSE_TOO_LARGE` | 响应连同其错误的长度，或者一个批量请求的所有响应的总长度。Resolver [查看](context.md#选择集和-lookahead)的选择也计入其中：一个请求的前 1,048,576 个不计，之后每个计一个字节。响应本身未超限、加上这些选择才超限时，错误码为 `TOO_MANY_LOOKAHEAD_SELECTIONS`。 |
| `limit_waiting` | 16,384 | 无 | 一个请求（或一个批量请求）中同时等待的字段和列表项。它不会拒绝任何请求：达到该数量时，只是推迟开始对象的下一个字段或列表的下一项，响应不变。它也会限制 [`DataLoader` 的批次](dataloader.md#何时加载)大小。 |
| `limit_decoded_bytes` | 16 MiB | `BAD_USER_INPUT` | 一个 [`Bytes`](custom_scalars.md#字节) 的文本所代表的字节。 |
| `limit_big_number_digits` | 4,096 | `BAD_USER_INPUT` | 一个 [`BigInt` 或 `BigDecimal`](custom_scalars.md#任意大小的数字) 的位数。 |

超过 `limit_execution_errors` 或 `limit_response_bytes` 时，操作停止，响应包含超限错误并省略 `data`。订阅按事件单独计算。超限事件返回 `data: null`，后续事件仍可继续发送。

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

根据字段开销设置深度和复杂度上限。如果你控制所有客户端，还可以通过[查询清单](persisted_queries.md#查询清单)限制能执行的文档。变量的内容仍然会变化，因此应保留输入限制。

## 通过 HTTP 的请求

以下是 `http::RequestOptions` 的方法，集成接受它：

| 方法 | 默认值 | 状态和错误码 | 计算什么 |
| --- | --- | --- | --- |
| `max_json_size` | 16 MiB | 413 `PAYLOAD_TOO_LARGE` | JSON 解压之后的字节。也包括 WebSocket 消息的字节。 |
| `max_json_values` | 1,000,000 | 422 `TOO_MANY_INPUT_VALUES` | 一个正文的变量和扩展中的值。 |
| `max_batch_size` | 1,000 | 422 `BATCH_TOO_LARGE` | 一个批量请求中的请求。`allow_batch(false)` 拒绝所有批量请求。 |

上传的限制在 `http::MultipartOptions` 中，用 `RequestOptions::multipart` 设置：

| 方法 | 默认值 | 计算什么 |
| --- | --- | --- |
| `max_file_size` | 256 MiB | 一个文件的字节，也包括其他每个部分的字节。JSON 部分同时受 `max_json_size` 限制。 |
| `max_num_files` | 64 | 一个请求的文件。 |
| `max_upload_size` | 1 GiB | 一个请求的所有文件的总字节。 |
| `max_upload_memory` | 64 MiB | 保存在内存中的所有文件的字节，即没有启用特性 `tempfile` 时。 |
| `max_num_parts` | 10,000 | 正文的部分。 |
| `max_num_headers`、`max_header_size` | 64、64 KiB | 一个部分的头。 |
| `max_name_length` | 4 KiB | 一个部分的名称。 |
| `max_num_map_entries`、`max_num_map_paths` | 各 10,000 | `map` 的条目，以及其中的路径。 |

前四个接受 `None`，表示没有限制。过大的请求错误码是 `PAYLOAD_TOO_LARGE`，文件、部分或头过多的请求是 `UPLOAD_LIMIT_EXCEEDED`。

连接的限制见 [WebSocket](websockets.md#限制)。

## 栈和内存

查询的各层是相互包含的 future，因此很深的查询需要栈。未经优化的构建所需的栈是 release 构建的几倍。`limit_recursive_depth`、`limit_nested_directives` 和 `limit_depth` 限制了它。如果要提高前两个，请同时编写测试，在与服务端的栈大小相同的线程上执行它们所允许的最深的查询：`tokio` 的线程有 2 MiB，除非其运行时的 `thread_stack_size` 另有设置。栈不够会使整个进程结束。

变量中的值占用的内存比它的文本多：一个很小的值最多约 180 字节。`max_json_values` 对一个请求限制了这一点。请把它乘以你同时允许的请求数量，后者不是本库的设置：请使用 Web 服务器的层。
