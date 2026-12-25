---
title: 默认值
---

参数或输入对象的字段可以有默认值。它写在模式中，在客户端省略该值时使用。有三种写法，对象、接口和输入对象的字段都相同：

- `default` 是类型的 `Default`。
- `default = 10` 是这个值。
- `default_with = "my_default()"` 是该表达式返回的值。

`null` 不算省略：如果类型不是 `Option`，它就是错误。

## 对象的字段

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

fn my_default() -> i32 {
    30
}

#[Object]
impl Query {
    // 0
    async fn test1(&self, #[graphql(default)] value: i32) -> i32 { todo!() }

    // 10
    async fn test2(&self, #[graphql(default = 10)] value: i32) -> i32 { todo!() }
    
    // 30
    async fn test3(&self, #[graphql(default_with = "my_default()")] value: i32) -> i32 { todo!() }
}
```

## 接口的字段

```rust
# extern crate graphql_turbo;
# fn my_default() -> i32 { 5 }
# struct MyObj;
# #[Object]
# impl MyObj {
#    async fn test1(&self, value: i32) -> i32 { todo!() }
#    async fn test2(&self, value: i32) -> i32 { todo!() }
#    async fn test3(&self, value: i32) -> i32 { todo!() }
# }
use graphql_turbo::*;

#[derive(Interface)]
#[graphql(
    field(name = "test1", ty = "i32", arg(name = "value", ty = "i32", default)),
    field(name = "test2", ty = "i32", arg(name = "value", ty = "i32", default = 10)),
    field(name = "test3", ty = "i32", arg(name = "value", ty = "i32", default_with = "my_default()")),
)]
enum MyInterface {
    MyObj(MyObj),
}
```

## 输入对象的字段

```rust
# extern crate graphql_turbo;
# fn my_default() -> i32 { 5 }
use graphql_turbo::*;

#[derive(InputObject)]
struct MyInputObject {
    #[graphql(default)]
    value1: i32,

    #[graphql(default = 10)]
    value2: i32,

    #[graphql(default_with = "my_default()")]
    value3: i32,
}
```
