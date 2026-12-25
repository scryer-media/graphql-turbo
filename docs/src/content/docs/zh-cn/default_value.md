---
title: 默认值
---

默认值会出现在模式中。客户端省略参数或输入字段时，服务端使用默认值。对象和接口的参数以及输入对象的字段都支持以下三种写法。

- `default` 是类型的 `Default`。
- `default = 10` 是这个值。
- `default_with = "my_default()"` 是该表达式返回的值。

显式传入 `null` 不会触发默认值。若参数可为空，Resolver 收到 `None`。下面的 `test2` 参数不可为空，因此传入 `null` 会报错。

| 选择 | 结果 |
| --- | --- |
| `test2` | `10` |
| `test2(value: 0)` | `0` |
| `test2(value: null)` | 校验错误 |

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
    async fn test1(&self, #[graphql(default)] value: i32) -> i32 { value }

    // 10
    async fn test2(&self, #[graphql(default = 10)] value: i32) -> i32 { value }

    // 30
    async fn test3(&self, #[graphql(default_with = "my_default()")] value: i32) -> i32 { value }
}

# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# let result = schema.execute("{ test1 test2 test3 zero: test2(value: 0) }").await;
# assert_eq!(result.data, value!({"test1": 0, "test2": 10, "test3": 30, "zero": 0}));
# assert!(schema.execute("{ test2(value: null) }").await.is_err());
# }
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
