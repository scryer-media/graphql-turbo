---
title: 输入对象 (InputObject)
---

派生 `InputObject` 可以把相关参数组合起来。下面的 `coordinate` 包含经纬度，`radius` 则是独立参数。输出使用[简单对象](define_simple_object.md)。同一个 Rust 结构体也可以[同时用于输入和输出](define_simple_object.md#同时用于输入和输出)。

注释是字段的描述，`#[graphql(name = "…")]` 设置字段的名称。

```rust
# extern crate graphql_turbo;
# #[derive(SimpleObject)]
# struct User { a: i32 }
use graphql_turbo::*;

#[derive(InputObject)]
struct Coordinate {
    latitude: f64,
    longitude: f64
}

struct Mutation;

#[Object]
impl Mutation {
    async fn users_at_location(&self, coordinate: Coordinate, radius: f64) -> Vec<User> {
        // Look them up in the database.
#       todo!()
    }
}
```

## 泛型 `InputObject`

GraphQL 没有泛型，所以泛型输入对象与每个类型一起使用时都需要名称。下面生成两个类型：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(InputObject)]
# struct SomeType { a: i32 }
# #[derive(InputObject)]
# struct SomeOtherType { a: i32 }
#[derive(InputObject)]
#[graphql(concrete(name = "SomeName", params(SomeType)))]
#[graphql(concrete(name = "SomeOtherName", params(SomeOtherType)))]
pub struct SomeGenericInput<T: InputType> {
    field1: Option<T>,
    field2: String
}
```

每个泛型参数必须是 `InputType`。模式中有：

```graphql
input SomeName {
  field1: SomeType
  field2: String!
}

input SomeOtherName {
  field1: SomeOtherType
  field2: String!
}
```

在 Resolver 或其他输入对象中，它就是普通的泛型类型：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(InputObject)]
# struct SomeType { a: i32 }
# #[derive(InputObject)]
# struct SomeOtherType { a: i32 }
# #[derive(InputObject)]
# #[graphql(concrete(name = "SomeName", params(SomeType)))]
# #[graphql(concrete(name = "SomeOtherName", params(SomeOtherType)))]
# pub struct SomeGenericInput<T: InputType> {
#     field1: Option<T>,
#     field2: String
# }
#[derive(InputObject)]
pub struct YetAnotherInput {
    a: SomeGenericInput<SomeType>,
    b: SomeGenericInput<SomeOtherType>,
}
```

`params()` 接受多个类型，用逗号分隔。

如果它同时也是对象，每个具体类型都需要两个名称：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(concrete(
    name = "SomeGenericTypeOut",
    input_name = "SomeGenericTypeIn",
    params(i32),
))]
pub struct SomeGenericType<T: InputType + OutputType> {
    field1: Option<T>,
    field2: String
}
```

## 隐藏敏感数据

用 `secret` 标记不能出现在日志中的内容：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
pub struct CredentialsInput {
    username: String,
    #[graphql(secret)]
    password: String,
}
```

它在日志和错误中是 `<secret>`。启用特性 `secrecy` 后，类型为 `SecretString` 或 `SecretBox` 的字段不需要标记也会被隐藏。在日志中，schema 里不存在的参数或输入字段的值同样是 `<secret>`，因为它可能是某个保密名称的误写。

## 展开字段

`#[graphql(flatten)]` 用另一个输入对象的字段代替该字段：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
pub struct ChildInput {
    b: String,
    c: String,
}

#[derive(InputObject)]
pub struct ParentInput {
    a: String,
    #[graphql(flatten)]
    child: ChildInput,
}

// Is the same as

#[derive(InputObject)]
pub struct Input {
    a: String,
    b: String,
    c: String,
}
```
