---
title: 可用的扩展列表
---

| 扩展 | 特性 |
| --- | --- |
| `extensions::Analyzer` | 始终可用 |
| `extensions::ApolloTracing` | `apollo_tracing` |
| `extensions::LimitReport` | 始终可用 |
| `extensions::Logger` | `log` |
| `extensions::Tracing` | `tracing` |
| `graphql_turbo_extras::OpenTelemetry` | crate `graphql-turbo-extras` 的 `opentelemetry` |

## Analyzer

注册 `extensions::Analyzer` 后，响应会包含 `extensions.analyzer.depth` 和 `extensions.analyzer.complexity`。若要根据这两项指标拒绝操作，请设置[模式限制](depth_and_complexity.md)。

## Apollo Tracing

它把每个 Resolver 所用的时间添加到响应的扩展中，使用 [Apollo Tracing 的格式](https://github.com/apollographql/apollo-tracing)，其作者已不再开发这种格式。例子见 [Apollo Tracing](apollo_tracing.md)。

## 限制报告

`extensions::LimitReport` 在响应中添加 `extensions.limits`：请求对模式的每项限制用了多少，以及其中哪些限制会拒绝它。`LimitReport::always()` 对每个请求都添加，`LimitReport::on_request()` 只对要求它的请求添加。例子见[请求的用量](limits.md#请求的用量)。

## Logger

它把每个操作的类型和名称，以及每个错误的 `code` 和 `path`，写入 crate [log](https://crates.io/crates/log)，级别是 `info`，target 是 `graphql-turbo`。被拒绝的请求的错误也在其中。

其中没有来自客户端或 Resolver 的值，因为这些可能是个人数据。`Logger::with_options` 接受这些扩展共用的 `TellOptions`：`with_document` 写入文档及其参数和变量，标记为 [`secret`](define_input_object.md#隐藏敏感数据) 的除外；`with_variables` 按发送时的样子写入变量；`with_error_messages` 写入错误的文本。打开其中任何一项之前，请考虑谁可以读取日志。

## OpenTelemetry

它为 crate [opentelemetry](https://crates.io/crates/opentelemetry) 生成请求、请求的各个步骤及其 Resolver 的 span。设置方法见 [`graphql-turbo-extras` 的 README](https://github.com/scryer-media/graphql-turbo/tree/main/extras)。

它的 span 中没有来自客户端或 Resolver 的值，因为这些可能是个人数据。`with_options` 接受 `TellOptions`，其中的 `with_document`、`with_variables` 和 `with_error_messages` 可以添加它们。如果请求没有被采样，因此请求的 span 不作记录，就没有其他 span。

## Tracing

这个扩展告诉 [tracing crate](https://crates.io/crates/tracing) 的 subscriber 请求做了什么。它需要特性 `tracing`。所有内容的 target 都是 `graphql_turbo::graphql`：

| 级别 | 内容 |
|---|---|
| `INFO` | span `request` 或 `subscribe`、`parse`、`validation`，以及带有 `operation` 名称的 `execute`；每个错误有一个事件 `error`，带有它的 `code` 和 `path` |
| `DEBUG` | 对每个不是标量或枚举的字段，有一个带有 `path`、`parent_type` 和 `return_type` 的 span `field` |

如果没有 subscriber 需要它们，这个扩展的代价只是这一次询问，每个请求询问一次。

其中没有来自客户端或 Resolver 的值，因为这些可能是个人数据。以下设置默认关闭：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use graphql_turbo::extensions::{TellOptions, Tracing};

let options = TellOptions::new()
    // The document with its arguments and variables, as `source` of `parse`.
    .with_document(true)
    // The text of an error, as `error` of its event.
    .with_error_messages(true)
    // Spans for scalars and enums as well.
    .with_scalars(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing::with_options(options))
    .finish()
    .unwrap();
```
