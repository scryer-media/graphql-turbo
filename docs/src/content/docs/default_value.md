---
title: Default value
---

An argument or a field of an input object can have a default, which stands in the schema and is used when a client leaves it out. There are three ways to write one, and they are the same for the fields of objects, interfaces and input objects:

- `default` is the `Default` of the type.
- `default = 10` is that value.
- `default_with = "my_default()"` is what the expression returns.

A `null` is not left out: for a type that is not an `Option` it is an error.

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
    async fn test1(&self, #[graphql(default)] value: i32) -> i32 { todo!() }

    // 10
    async fn test2(&self, #[graphql(default = 10)] value: i32) -> i32 { todo!() }
    
    // 30
    async fn test3(&self, #[graphql(default_with = "my_default()")] value: i32) -> i32 { todo!() }
}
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
