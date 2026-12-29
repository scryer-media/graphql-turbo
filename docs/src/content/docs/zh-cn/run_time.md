---
title: 运行时间
---

## 保留文档

默认情况下，模式会为每个请求解析、校验文档并生成执行计划。启用 `document_cache` 可以复用重复文档的处理结果。将变化的值放进变量，保持查询文本不变。同时运行的订阅不需要这个缓存也会[共用文档](websockets.md#许多查询相同的订阅)。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    fn item(&self, id: i32) -> String {
        format!("Item {id}")
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();

let query = "query Item($id: Int!) { item(id: $id) }";
for (id, expected) in [(5, "Item 5"), (8, "Item 8")] {
    let request = Request::new(query)
        .variables(Variables::from_value(value!({ "id": id })));
    let response = schema.execute(request).await.into_result().unwrap();
    assert_eq!(response.data, value!({ "item": expected }));
}
# }
```

默认缓存最多容纳 1,024 份文档，总大小不超过 32 MiB。文本超过 128 KiB 或单项占用超过总预算八分之一时不会缓存。可以用 `DocumentCacheOptions` 调整限制并设置过期时间。

两次请求的查询文本相同，因此第二次可以复用已缓存的文档和计划。模式仍会检查 `$id` 的新值，并用 `8` 调用 `item`。

文档缓存不保存响应数据。自动[持久化查询](persisted_queries.md)会启用这个缓存，并允许客户端用哈希代替查询文本。HTTP 响应缓存见[缓存控制](cache_control.md)。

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
