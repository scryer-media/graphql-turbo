---
title: Default value
---

A default appears in the schema and applies when the client omits the argument or input field. Object and interface arguments and input object fields use the same three forms.

- `default` is the `Default` of the type.
- `default = 10` is that value.
- `default_with = "my_default()"` is what the expression returns.

Explicit `null` bypasses the default. For a nullable argument the resolver receives `None`. For the non-null `test2` argument below, `null` is invalid.

| Selection | Outcome |
| --- | --- |
| `test2` | `10` |
| `test2(value: 0)` | `0` |
| `test2(value: null)` | Validation error |

## Object field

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

## Interface field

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

## Input object field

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
