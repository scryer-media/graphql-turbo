---
title: Apollo Tracing 支持
---

启用 `apollo_tracing` 特性并注册 `ApolloTracing` 后，响应的 `extensions.tracing` 中会包含按 [Apollo Tracing 格式](https://github.com/apollographql/apollo-tracing)记录的解析耗时。

扩展只测量每个响应中最先启动的 10,000 个 Resolver。收到跟踪响应的客户端都能看到这些耗时，请仅在允许公开这些信息的场景启用。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use graphql_turbo::extensions::ApolloTracing;

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(ApolloTracing)
    .finish().unwrap();
```
