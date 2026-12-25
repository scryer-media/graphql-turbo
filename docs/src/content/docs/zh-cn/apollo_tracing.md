---
title: Apollo Tracing 支持
---

这个扩展测量每个 Resolver 需要多长时间，并以 [Apollo Tracing 的格式](https://github.com/apollographql/apollo-tracing)把它放进响应的 `extensions` 中的 `tracing`。它需要特性 `apollo_tracing`。

一个响应包含最先运行的 10,000 个 Resolver，其余的不会测量。每个客户端都会得到这些数字，因此不要对公众一直启用它。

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
