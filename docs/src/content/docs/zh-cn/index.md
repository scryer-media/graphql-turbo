---
title: 介绍
---

用 `graphql-turbo` 在 Rust 中构建 GraphQL 服务器。先用 Rust 方法定义字段，再通过 `#[Object]` 宏把字段暴露给客户端。同步计算用 `fn`，需要等待 I/O 时用 `async fn`。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The sum of two numbers.
    fn add(&self, a: i32, b: i32) -> Result<i32> {
        a.checked_add(b).ok_or_else(|| Error::new("Sum out of range"))
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ add(a: 1, b: 2) }").await;
assert_eq!(response.data, value!({ "add": 3 }));
# }
```

示例返回 `{"data":{"add":3}}`。客户端指定字段和参数。`schema.execute` 校验查询，调用 `Query::add`，再将结果放到对应的字段名下。

**阅读路线**

- [用 axum 启动服务](quickstart.md)，也可以[使用 actix-web](integrations_to_actix_web.md)。
- [为模式选择 Rust 类型](typesystem.md)，然后[测试查询](testing.md)。
- [迁移现有的 async-graphql 服务](migrating_from_async_graphql.md)。

`graphql-turbo` 遵循 [2025 年 9 月的规范](https://spec.graphql.org/September2025/)，支持查询、变更和订阅、[上传](query_and_mutation.md#文件上传)、[持久化查询](persisted_queries.md)、[DataLoader](dataloader.md)、[Apollo Federation](apollo_federation.md)，以及[在运行时创建的模式](dynamic_schema.md)。它直接支持的服务器是 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md)。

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

对外提供服务前，请阅读 [HTTP 请求处理](http_requests.md)，并为模式设置[查询限制](limits.md)。
