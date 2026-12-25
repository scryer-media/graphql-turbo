# 可用的扩展列表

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

此扩展位于 [`graphql-turbo-extras`](https://crates.io/crates/graphql-turbo-extras) crate 中。有关安装说明和使用示例，请参阅 [extras crate README](https://github.com/async-graphql/async-graphql/tree/master/extras)。

## Tracing
*Available in the repository*

`Tracing` 扩展提供 [tracing crate](https://crates.io/crates/tracing) 的集成，允许您向 `graphql-turbo` 添加一些跟踪功能，有点像`Logger` 扩展。
