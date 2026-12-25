---
title: 可用的扩展列表
---

`graphql-turbo` 中有很多可用的扩展用于增强你的 GraphQL 服务器。

## Analyzer
*Available in the repository*

`Analyzer` 扩展将在每个响应的扩展中输出 `complexity` 和 `depth` 字段。

## Apollo Tracing
*Available in the repository*

`Apollo Tracing` 扩展用于在响应中包含此查询分析数据。此扩展程序遵循旧的且现已弃用的 [Apollo Tracing Spec](https://github.com/apollographql/apollo-tracing) 。 

## Logger
*Available in the repository*

`Logger` 是一个简单的扩展，允许你向 `graphql-turbo` 添加一些日志记录功能。这也是学习如何创建自己的扩展的一个很好的例子。 

## OpenTelemetry
*Available in the `graphql-turbo-extras` crate*

`OpenTelemetry` 扩展提供 [opentelemetry crate](https://crates.io/crates/opentelemetry) 的集成，以允许你的应用程序从 `graphql-turbo` 捕获分布式跟踪和指标。

此扩展位于 [`graphql-turbo-extras`](https://crates.io/crates/graphql-turbo-extras) crate 中。有关安装说明和使用示例，请参阅 [extras crate README](https://github.com/scryer-media/graphql-turbo/tree/main/extras)。

它的 span 不包含来自客户端或 Resolver 的值，因为那可能是个人数据。`with_document`、`with_variables` 和 `with_error_messages` 可以加入它们。如果请求的 span 不记录（例如请求没有被采样），则没有其它 span。

## Tracing
*Available in the repository*

`Tracing` 扩展把请求的执行过程告诉 [tracing crate](https://crates.io/crates/tracing) 的订阅者，需要特性 `tracing`。所有内容的 target 都是 `graphql_turbo::graphql`：

| 级别 | 内容 |
|---|---|
| `INFO` | span `request` 或 `subscribe`、`parse`、`validation`，以及带有操作名 `operation` 的 `execute`；每个错误有一个事件 `error`，带有它的 `code` 和 `path` |
| `DEBUG` | 每个不是标量或枚举的字段有一个 span `field`，带有 `path`、`parent_type` 和 `return_type` |

如果没有订阅者接收它们，每个请求只会询问一次，此外没有开销。

其中没有来自客户端或 Resolver 的值，因为那可能是个人数据。以下设置默认关闭：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use graphql_turbo::extensions::Tracing;

let tracing = Tracing::config()
    // 带有参数和变量的文档，作为 `parse` 的 `source`。
    .with_document(true)
    // 错误的文本，作为事件的 `error`。
    .with_error_messages(true)
    // 标量和枚举也有 span。
    .with_trace_scalars(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(tracing)
    .finish()
    .unwrap();
```
