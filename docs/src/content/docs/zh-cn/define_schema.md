---
title: 模式 (Schema)
---

在启动时构建一次模式。将根对象传给 `Schema::build`，配置构建器，再调用 `finish()`。未使用的根类型用 `EmptyMutation` 和 `EmptySubscription` 代替。若类型重名或对象未完整实现接口等，构建会返回 `SchemaError`。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn version(&self) -> &str {
        "1.0"
    }
}

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .limit_depth(12)
    .finish()
    .unwrap();
```

使用默认设置时可以直接调用 `Schema::new`。克隆模式即可让多个处理函数共享已构建的模式。

## 模式包含哪些类型

构建器从各操作的根类型出发，沿类型引用收集类型。例如，返回具体对象不会自动注册它实现的全部接口。用 `register_output_type` 或 `register_input_type` 补充无法从根访问的类型。参见[手动注册接口](define_interface.md#手动注册接口)。

## 整数

Rust 的每种整数类型都是 `Int`，而 GraphQL 的 `Int` 是 32 位的。响应中更大的值是其字段的错误。需要 64 位的字段请使用 [`Long`](custom_scalars.md#超过-32-位的整数)。

`int_width(IntWidth::Bits64)` 允许每个 `Int` 使用底层 Rust 类型的取值范围，但 SDL 和内省中仍然显示 `Int`。仅当所有客户端都能表示这些值时才启用此设置。例如，按 32 位整数生成的客户端无法表示下面的结果。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn bytes(&self) -> i64 {
        3_000_000_000
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ bytes }").await;
assert!(response.is_err());

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .int_width(IntWidth::Bits64)
    .finish()
    .unwrap();
let response = schema.execute("{ bytes }").await;
assert_eq!(response.data, value!({ "bytes": 3_000_000_000_i64 }));
# }
```
