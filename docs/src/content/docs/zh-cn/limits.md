---
title: 限制
---

小请求也可能触发大量数据库调用或生成很大的响应。文档超限时，`extensions.code` 标识[未通过的检查](error_codes.md)，`extensions.limit` 给出配置的上限。如果能确定实际值，`extensions.actual` 会给出该值。

用 `RequestOptions` 限制传入的 HTTP 数据，用 `SchemaBuilder` 限制校验和执行阶段的工作量。模式会在运行任何 Resolver 之前检查文档限制。响应超限可能在变更已写入数据后才中止执行，已完成的写入仍然有效。

## 模式

以下是 `SchemaBuilder` 的方法，静态模式和动态模式都有：

| 方法 | 默认值 | [安全上限](#安全上限) | 错误码 | 计算什么 |
| --- | --- | --- | --- | --- |
| `limit_depth` | 无 | 无 | `QUERY_TOO_DEEP` | 从根开始的最长路径上的字段数。 |
| `limit_complexity` | 无 | 无 | `QUERY_TOO_COMPLEX` | 字段的代价，[由你设置](depth_and_complexity.md)。 |
| `limit_aliases` | 无 | 无 | `ALIAS_LIMIT_EXCEEDED` | 查询中的别名。 |
| `limit_recursive_depth` | 32 | 32 | `RECURSION_LIMIT_EXCEEDED` | 相互嵌套的、带有选择集的字段数。片段中的字段按片段展开后的层数计算。最大为 32，[启用 `grow-stack`](#更深的请求) 时为 256。 |
| `limit_nested_selections` | 128 | 128 | `TOO_MANY_NESTED_SELECTIONS` | 嵌套选择集的层数，包括字段、内联片段和展开的片段。最大为 128，[启用 `grow-stack`](#更深的请求) 时为 512。解析器对文档的每个定义也限制为 128 层；如果此限制更大，则以它为准。 |
| `limit_selections` | 50,000 | 500,000 | `TOO_MANY_SELECTIONS` | 操作的字段和片段，或者一个批量请求中所有操作的总数。片段每展开一次就计算一次。对接口或联合类型的选择，数据中出现的每种对象类型都会再计算一次。 |
| `limit_document_items` | 50,000 | 1,000,000 | `TOO_MANY_DOCUMENT_ITEMS` | 文档文本的组成部分，在解析时计算：定义、选择、变量、参数、指令、列表的元素、输入对象的字段和类型中的列表。为一个批量请求解析的文档一起计算。 |
| `limit_directives` | 32 | 无 | `DIRECTIVE_LIMIT_EXCEEDED` | 一处的指令：字段、片段、片段的展开、变量或操作上的指令。 |
| `limit_nested_directives` | 64 | 64 | `TOO_MANY_NESTED_DIRECTIVES` | 字段路径上的自定义指令数，不包括 `@include` 和 `@skip`。 |
| `limit_introspection_depth` | 2 | 无 | `INTROSPECTION_TOO_DEEP` | 内省查询中 `fields`、`interfaces`、`possibleTypes` 和 `inputFields` 列表的嵌套层数。 |
| `limit_field_comparisons` | 1,000,000 | 10,000,000 | `TOO_MANY_FIELD_COMPARISONS` | 校验时因响应名称相同而需要比较的字段、其参数的值，以及通向这些字段的片段。在接口上选择的字段，每多一个计算其复杂度的对象就计一次；因这类对象过多而超限时，错误码为 `TOO_MANY_COMPLEXITY_CALCULATIONS`。 |
| `limit_validation_errors` | 100 | 100,000 | `TOO_MANY_VALIDATION_ERRORS` | 响应中的校验错误。 |
| `limit_input_values` | 250,000 | 10,000,000 | `TOO_MANY_INPUT_VALUES` | 操作或批量请求的解析函数同时持有的输入值，不含[请求自身带来的数量](#输入值)。变量每使用一次就读取一次，参数则为每个带有该参数的字段所在的对象读取一次。解析函数结束后，其参数所占的数量即归还，可供其他字段使用。变量检查和校验各自单独计数，上限相同。为单个值补上的列表也计算在内，输入对象省略的字段所用的默认值同样计算在内。输入对象在列表、`Box` 或参数中按其 Rust 类型所占的内存计算，每 64 字节计一个。带指数的 `BigDecimal` 按展开后的位数计算。 |
| `limit_execution_errors` | 10,000 | 500,000 | `TOO_MANY_EXECUTION_ERRORS` | 一个响应中字段的错误，或者一个批量请求的所有响应中的总数。 |
| `limit_response_bytes` | 64 MiB | 256 MiB | `RESPONSE_TOO_LARGE` | 响应连同其错误的长度，或者一个批量请求的所有响应的总长度。Resolver [查看](context.md#选择集和-lookahead)的选择也计入其中：一个请求的前 1,048,576 个不计，之后每个计一个字节。响应本身未超限、加上这些选择才超限时，错误码为 `TOO_MANY_LOOKAHEAD_SELECTIONS`。一个 WebSocket 连接的所有未完成响应[共用该限制](websockets.md#限制)，但不会因此被拒绝。 |
| `limit_waiting` | 2,048 | 2,048 | 无 | 一个请求（或一个批量请求）中同时等待的字段和列表项。它不会拒绝任何请求：达到该数量时，只是推迟开始对象的下一个字段或列表的下一项，响应不变。其中的对象共占用 128 MiB 内存时也是如此。它也会限制 [`DataLoader` 的批次](dataloader.md#何时加载)大小。一个 WebSocket 连接的所有操作[共用该限制](websockets.md#限制)。 |
| `limit_decoded_bytes` | 16 MiB | 4 GiB | `BAD_USER_INPUT` | 一个 [`Bytes`](custom_scalars.md#字节) 的文本所代表的字节。 |
| `limit_big_number_digits` | 4,096 | 1,000,000 | `BAD_USER_INPUT` | 一个 [`BigInt` 或 `BigDecimal`](custom_scalars.md#任意大小的数字) 的位数。 |
| `limit_label_bytes` | 1 KiB | 无 | `BAD_USER_INPUT` | 启用特性 `incremental-delivery` 时，一个 `@defer` 或 `@stream` 的 `label` 的字节数。每个有剩余内容的对象或列表都会发送它，并计入 `limit_response_bytes`。 |

默认值的选择是为了让本库为单个请求占用的内存保持在 256 MiB 左右。Resolver 返回或自身持有的数据另计。如果需要更大的导出或更长的输入列表，请调高该请求所达到的限制，并测试它占用多少内存。

### 内省

GraphiQL 的内省查询需要 `limit_depth` 至少为 15，`limit_complexity` 至少为 220。使用 `exempt_introspection` 时，`__schema` 和 `__type` 之下的内容[不计入这两项](depth_and_complexity.md#内省)，其他限制仍然有效。

### 输入值

请求可以持有的输入值多于 `limit_input_values`，多出的部分是请求自身带来的数量：文档中的每一项计一个（计法与 `limit_document_items` 相同），再加上其变量中的值，变量只计一次。这些项在解析文档时已经计数。

假设限制为 10，查询如下，`$n` 是一个包含 100 个数字的列表：

```graphql
query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }
```

该文档有 7 项：操作、变量、变量类型中的列表、两个字段和两个参数。列表计为 101：列表本身一个，每个数字一个。因此解析函数同时最多可以持有 10 + 7 + 101 = 118 个值。如果 `count` 需要等待，第一个持有 101 个值，第二个会被拒绝，因为两者合计 202 个。如果它立即返回，两个字段会先后执行。

以下部分始终占用该限制：

- 空格和注释不是文档中的项，因此更长的查询文本不会带来更多数量。
- 查询中的一段文本无论多长都只是一项，但每 64 字节多计一个值。放在变量中时，整段文本都算作请求自身带来的数量。
- 输入对象的字段名、自动填入的默认值，以及较大的输入对象所占的内存。

只带有[查询哈希](persisted_queries.md)的请求带来该文档的各项；用 `Request::set_parsed_query` 设置的文档，或由扩展提供的文档，也是如此。批量请求中，各个请求带来的数量相加，每个请求只计一次：它们合起来最多可以持有限制本身加上这些数量。

### 深度

`limit_recursive_depth` 和 `limit_nested_selections` 限制请求占用的栈。与其他限制不同，如果其中之一大于允许的最大值，就无法构建模式：`finish` 返回 `SchemaError::LimitTooLarge`。

超过 `limit_execution_errors` 或 `limit_response_bytes`，或者按数据中的类型计算后超过 `limit_selections` 时，操作停止，响应包含超限错误并省略 `data`。订阅按事件单独计算。超限事件返回 `data: null`，后续事件仍可继续发送。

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

## 安全上限

默认情况下，模式按自身的限制检查每个请求，即 `LimitMode::Strict`。使用 `LimitMode::SafeMax` 时，请求改为受每项限制的安全上限约束；如果设置方法给出的值更大，则以该值为准。它适用于开发环境，或者你信任其发送者的请求。

安全上限并不等于没有限制。它的目标是单个请求在不导致进程终止的前提下所能达到的最大值：不会 panic，也不会栈溢出。这样的请求占用的内存远多于默认限制之内的请求。它也可能耗时很长，许多这样的请求同时执行时，所需内存也可能超过可用内存。如果设置方法给出的值大于安全上限，该值不会被降低，它所允许的请求需要由你自行测试。`limit_recursive_depth` 和 `limit_nested_selections` 只有在[启用 `grow-stack`](#更深的请求) 时才能大于安全上限。

请求的模式取以下各项中第一个有设置的：

1. 请求数据中的 `LimitMode`。`Request::limit_mode` 会把它放入请求数据，`BatchRequest::limit_mode` 则对批量请求中的所有请求这样做。多次设置时，以最后一次为准。
2. 会话数据中的 `LimitMode`，例如 WebSocket 的 `on_connection_init` 所返回的数据。
3. `SchemaBuilder::limit_mode`，未设置时为 `Strict`。传给 `SchemaBuilder::data` 的 `LimitMode` 不起作用。

客户端发送的任何内容都不能设置该模式。使用集成时，可以在确认发送者身份之后，通过 `request_data` 将 `LimitMode` 放入请求数据。一个批量请求只有一种模式：只要其中有一个请求是 `Strict`，所有请求就都是 `Strict`。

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

该模式只影响上表中的限制。`limit_waiting` 不会拒绝请求，因此在两种模式下都以其设置方法的值为准；[HTTP 请求的限制](#通过-http-的请求)和连接的限制在两种模式下也相同。如果需要更大的正文，请另行设置。

## 稍后发送的部分

本节适用于 [`@defer` 和 `@stream`](query_and_mutation.md#稍后发送的部分)，它们需要特性 `incremental-delivery`。上述限制对一个响应的所有部分合并计算。超过 `limit_response_bytes` 或 `limit_execution_errors` 的部分以该错误结束，没有数据，客户端已得到的内容仍然有效。为此，每个尚未完成的部分会预留 `limit_response_bytes` 中的 256 字节。

另外两个上限不能设置。它们不会拒绝请求，客户端得到的数据相同，也没有错误，只是更早得到：

- **内存。** 留到后面的内容在发送之前一直占用内存。当一个请求中等待的内容占用 96 MiB（即 `limit_waiting` 的 128 MiB 的四分之三）时，不再把更多内容留到后面：之后的对象立即得到带 `@defer` 的片段中的字段，之后的列表立即得到所有列表项，客户端也不会收到关于这些部分的通知。已经通知过的部分仍会稍后发送；其中足够多的部分发送之后，这两个指令重新起作用。
- **相互嵌套的部分。** 一个部分可以包含其他部分，最多 16 层，片段和列表合并计算。更深的内容随它所在的最后一个部分一起发送，不会单独通知客户端。因此 17 个相互嵌套的 `@defer` 片段产生 16 个部分，其中最后一个包含两个片段的字段。这些片段在同一个对象中，还是在相互嵌套的对象中，结果都一样。

## 请求的用量

扩展 `LimitReport` 会在响应的扩展中添加 `limits`，订阅则在每个事件中添加。`LimitReport::always()` 对每个请求都添加，`LimitReport::on_request()` 只对请求数据或会话数据中有 `ReportLimits::On` 的请求添加。`ReportLimits::Off` 则不添加报告。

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

`used` 列出所有可能导致请求被拒绝的限制；没有该项限制或数值未知时为 `null`。`wouldRefuse` 列出请求超出的模式限制，只有使用 `SafeMax` 的请求才可能出现。在批量请求中 `shared` 为 `true`：其中的选择、文档组成部分、输入值、错误和字节是各个请求到目前为止的总数。输入值是同时持有的最大数量。

在执行前就被拒绝的请求没有报告，其错误中有相应的限制。报告会告诉响应的读者一个请求最多能用多少，因此请只在开发环境中使用，或只提供给可以了解这些信息的人。如果要自行统计，请实现 `Extension::limits_used`。

## 固定的限制

以下限制没有对应的设置：

| 内容 | 最大值 | 错误 |
| --- | --- | --- |
| 文档的一个值中相互嵌套的列表和对象 | 127 | `RECURSION_LIMIT_EXCEEDED` |
| 变量类型中相互嵌套的列表 | 128 | `RECURSION_LIMIT_EXCEEDED` |
| 请求的 JSON 中相互嵌套的列表和对象，包括请求本身 | 127 | 400 `INVALID_JSON` |

## 通过 HTTP 的请求

以下是 `http::RequestOptions` 的方法，集成接受它：

| 方法 | 默认值 | 状态和错误码 | 计算什么 |
| --- | --- | --- | --- |
| `max_json_size` | 16 MiB | 413 `PAYLOAD_TOO_LARGE` | JSON 解压之后的字节。也包括 WebSocket 消息的字节。 |
| `max_json_values` | 250,000 | 413 `TOO_MANY_JSON_VALUES` | 一个正文的变量和扩展中的值。 |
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

分部分发送的响应的时间在 `http::MultipartResponseOptions` 中，用 `RequestOptions::multipart_response` 设置。[分部分的响应](http_requests.md#分部分的响应)说明了它们的作用。`None` 关闭相应的一项：

| 方法 | 默认值 | 限制什么 |
| --- | --- | --- |
| `write_timeout` | 30 秒 | 客户端可以多久不接收发送给它的内容。 |
| `keepalive_interval` | 30 秒 | 可以多久不发送任何内容，以便发现已经离开的客户端。 |

连接的限制见 [WebSocket](websockets.md#限制)。一个连接最多同时有 200 个操作，使用 `LimitMode::SafeMax` 时为 10,000 个。

## 栈和内存

查询的各个字段是相互包含的 future，因此很深的查询需要栈。带有 `resolve` 的扩展在每个字段外层运行，所以每增加一个这样的扩展，每一层所需的栈都会增加，约相当于没有扩展时一层所需的栈。片段只在读取和检查文档时占用栈。未经优化的构建所需的栈是 release 构建的几倍。`limit_recursive_depth`、`limit_nested_directives` 和 `limit_depth` 限制了它。第一个不能超过 32：有一个这样的扩展时，即使是未经优化的构建，2 MiB 的线程也足够。`tokio` 的线程就是这个大小，除非其运行时的 `thread_stack_size` 另有设置。如果有更多这样的扩展、更小的线程或更大的 `limit_nested_directives`，请在与服务端的栈大小相同的线程上测试它们所允许的最深的查询。栈不够会使整个进程结束。

### 更深的请求

启用特性 `grow-stack` 后，剩余栈不多的请求会得到更多的栈，每次 4 MiB，用完即释放。这时 `limit_recursive_depth` 最大可为 256，`limit_nested_selections` 最大可为 512。默认值、安全上限和查询结果与不启用该特性时相同。

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", features = ["grow-stack"] }
```

该特性会构建 crate `stacker`，其中有一些汇编代码，需要 C 编译器。在 WebAssembly 以及 `stacker` 不支持的处理器上，该特性不起作用，限制仍为 32 和 128。

如果系统无法再提供一段栈，请求会 panic。在严格限制内存超额分配（overcommit）的系统上，或进程的地址空间限制很紧时，请为每个工作线程预留 8 MiB。

resolver 自身的调用至少有 768 KiB 的栈，减去请求在一层中所用的部分。请求仍可能在一处用尽栈：一个字段上的许多自定义指令，或许多带有 `resolve` 的扩展，都在同一层之内。响应的 JSON 与请求一样深，有列表时更深：许多程序最多读取 128 层，把 `Response::data` 读成 `Value` 以及用 `serde` 序列化 `Response` 也是如此。`Response::to_json` 和各个集成可以写出任意深度。很深的请求也可能有很深的错误，因为每个错误都带有路径：`limit_execution_errors` 限制了错误的数量。

变量中的值占用的内存比它的文本多：一个很小的值最多约 180 字节。`max_json_values` 对一个请求限制了这一点。请把它乘以你同时允许的请求数量，后者不是本库的设置：请使用 Web 服务器的层。
