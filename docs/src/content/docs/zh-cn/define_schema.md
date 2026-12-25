---
title: 模式 (Schema)
---

`Schema::build` 接受查询、变更和订阅类型。没有变更或订阅时，用 `EmptyMutation` 和 `EmptySubscription` 代替。`finish` 返回模式；如果它不是有效的模式，则返回 `SchemaError`，例如两个类型的名称相同，或者某个类型缺少接口要求的字段。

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

`Schema::new` 是不带设置的简写。克隆 `Schema` 的代价很小，克隆之间共享一切。

## 模式包含哪些类型

模式包含从这三个类型能够到达的类型，没有被引用的类型不在其中。接口，或者只有接口知道的类型，就可能是这种情况：用 `register_output_type` 和 `register_input_type` 手动添加类型，见[接口](define_interface.md#手动注册接口)。

## 整数

Rust 的每种整数类型都是 `Int`，而 GraphQL 的 `Int` 是 32 位的。响应中更大的值是其字段的错误。需要 64 位的字段请使用 [`Long`](custom_scalars.md#超过-32-位的整数)。

`int_width(IntWidth::Bits64)` 使每个 `Int` 与它背后的 Rust 类型一样宽。客户端在模式中看不到这一点，把 `Int` 保存为 32 位的客户端可能会失败，或者截断更大的数字。因此它只适合所有客户端都由你控制的服务端。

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
