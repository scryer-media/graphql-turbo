# 可用的扩展列表

`graphql-turbo` 中有很多可用的扩展用于增强你的 GraphQL 服务器。

## Analyzer
*Available in the repository*

`Analyzer` 扩展将在每个响应的扩展中输出 `complexity` 和 `depth` 字段。

## Apollo Persisted Queries
*Available in the repository*

要提高大型查询的性能，你可以启用此扩展，每个查询语句都将与一个唯一 ID 相关联，因此客户端可以直接发送此 ID 查询以减少请求的大小。

这个扩展不会强迫你使用一些缓存策略，你可以选择你想要的缓存策略，你只需要实现 `CacheStorage` trait：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
pub trait CacheStorage: Send + Sync + Clone + 'static {
    /// Load the query by `key`.
    fn get(&self, key: String) -> impl Future<Output = Option<String>> + Send;
    /// Save the query by `key`.
    fn set(&self, key: String, query: String) -> impl Future<Output = ()> + Send;
}
```

查询通过验证之后才会保存。如果没有与哈希对应的已保存查询，错误的扩展信息中会有代码 `PERSISTED_QUERY_NOT_FOUND`，客户端随后会重新发送查询。没有启用此扩展的服务器会返回 `PERSISTED_QUERY_NOT_SUPPORTED`。

References: [Apollo doc - Persisted Queries](https://www.apollographql.com/docs/react/api/link/persisted-queries/)

## Apollo Tracing
*Available in the repository*

`Apollo Tracing` 扩展用于在响应中包含此查询分析数据。此扩展程序遵循旧的且现已弃用的 [Apollo Tracing Spec](https://github.com/apollographql/apollo-tracing) 。 
如果你想支持更新的 Apollo Reporting Protocol，推荐使用 [graphql-turbo Apollo studio extension](https://github.com/async-graphql/async_graphql_apollo_studio_extension) 。

## Apollo Studio
*Available at [graphql-turbo/async_graphql_apollo_studio_extension](https://github.com/async-graphql/async_graphql_apollo_studio_extension)*

 `graphql-turbo` 提供了实现官方 [Apollo Specification](https://www.apollographql.com/docs/studio/setup-analytics/#third-party-support) 的扩展，位于 [async-graphql-extension- apollo-tracing](https://github.com/async-graphql/async_graphql_apollo_studio_extension) 和 [crates.io](https://crates.io/crates/async-graphql-extension-apollo-tracing) 。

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
