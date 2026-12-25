---
title: 介绍
---

`graphql-turbo` 是用 Rust 编写 GraphQL 服务端的库。你用 Rust 类型和 `async fn` 编写模式，宏由它们生成 GraphQL 类型，编译器检查两者是否相符。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The sum of two numbers.
    async fn add(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ add(a: 1, b: 2) }").await;
assert_eq!(response.data, value!({ "add": 3 }));
# }
```

它遵循 [2025 年 9 月的规范](https://spec.graphql.org/September2025/)，支持查询、变更和订阅、[上传](query_and_mutation.md#文件上传)、[持久化查询](persisted_queries.md)、[DataLoader](dataloader.md)、[Apollo Federation](apollo_federation.md)，以及[在运行时创建的模式](dynamic_schema.md)。它直接支持的服务器是 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md)。

## 来源

`graphql-turbo` 是 [async-graphql](https://github.com/async-graphql/async-graphql) 的硬分叉，大部分设计归功于它的作者和贡献者。它包含 [yaaytravel 的分叉](https://github.com/yaaytravel/async-graphql)在编译时间和运行时间上的工作，感谢其作者。

它不与 async-graphql 保持兼容。[迁移指南](migrating_from_async_graphql.md)列出了服务端或客户端能看到的每一处变化。

## 有什么不同

- **编译时间。** 宏生成的代码更少，库中更多的部分只编译一次，而不是在你的 crate 中再次编译。只把模式写入文件的程序[不需要 Resolver](sdl_export.md#不带-resolver-的构建)。
- **运行时间。** 在解析字段的同时把响应写成文本。模式可以[保留文档](run_time.md#保留文档)：客户端反复发送的文档只检查和规划一次。
- **限制。** 客户端能够放大的东西几乎都[有限制](limits.md)，并且大多数限制默认启用。
- **错误。** 库的每个错误都有一个不变的[错误码](error_codes.md)。
- **请求。** 集成会拒绝[任何网页都能引发的请求](http_requests.md#接受哪些请求)。
- **标量。** `DateTime`、`Date`、`Duration`、`UUID`、`Bytes`、`Long` 等[不需要其他 crate](scalars.md)。

仓库中的 `cargo xtask compile-bench` 和 `cargo xtask run-bench` 可以在你的机器上测量前两项。

## 适合谁

它适合模式很大、在意构建时间的服务端，以及面对不受自己控制的客户端的服务端。它需要 Rust 1.97 或更高版本。如果你需要 poem、warp、rocket 或 WebAssembly，请使用 async-graphql。

请从[快速开始](quickstart.md)读起。
