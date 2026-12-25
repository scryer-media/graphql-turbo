---
title: 运行时间
---

## 保留文档

客户端会反复发送相同的查询。默认情况下，每个请求都会解析、检查和规划一次。使用 `document_cache` 后，模式保留有效的文档：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();
```

它最多保留 1,024 个文档，连同属于它们的一切最多 32 MiB，并且不保留超过 128 KiB 的文本。需要超过八分之一内存的文档不会保留，最久没有使用的文档会为其他文档让出位置。`DocumentCacheOptions` 可以改变这些数字，还可以设置一段时间，在此之后重新检查文档。

客户端应当以变量的形式发送会变化的内容，而不是写在文本中，这样文本就保持不变。使用[持久化查询](persisted_queries.md)时只发送哈希。自动持久化查询会自行启用这个缓存。

## 为许多对象加载一次

请求的大部分时间通常用于等待数据库。[DataLoader](dataloader.md) 或[批量 Resolver](define_complex_object.md#一次为多个对象解析一个字段) 用一次调用加载列表各项所需的内容，[LookAhead](context.md#选择集和-lookahead) 则告诉 Resolver 哪些内容根本不必加载。

## release profile 的设置

release 构建把每个 crate 分成 16 份并行编译（`codegen-units`），在同一个 crate 的各份之间优化，但不跨 crate 优化。有两个设置可以改变这一点：

```toml
[profile.release]
lto = "thin"
codegen-units = 1
```

`lto = "thin"` 在程序的所有 crate 之间优化，因此本库的小函数会内联到你的 Resolver 中，反之亦然。`codegen-units = 1` 把每个 crate 作为一个整体编译。两者都会使构建时间更长。它们是程序的设置：库的 `Cargo.toml` 中的这些设置不会被使用。

它们带来多少收益取决于你的 Resolver，因此请测量你的程序。仓库中的 `cargo xtask run-bench` 在 macOS 上统计本库的基准测试在使用和不使用 `codegen-units = 1` 时的指令数。

## 构建模式

模式只在服务端启动时构建一次，它的克隆共享一切。`finish` 所做的事，之后的请求就不必再做：

- 它检查模式，对客户端无法使用的内容返回 [`SchemaError`](migrating_from_async_graphql.md#模式会被检查)：缺少的或种类不对的类型、无效的或重复的名称、没有字段的对象、没有按声明实现的接口、不匹配的默认值，以及无休止地需要自身的类型和指令。
- 它按名称对类型排序，并为每个字段和参数记下其类型所在的位置，这样请求就不必再查找。

构建模式的测试可以在服务端启动之前发现同样的错误。[测试](testing.md)中有一个例子。
