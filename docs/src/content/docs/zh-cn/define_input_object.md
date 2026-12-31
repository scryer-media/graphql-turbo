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

## 把字段作为参数

在 resolver 的参数上使用 `#[graphql(flatten)]`，输入对象的字段就成为该字段的参数，这样多个 resolver 可以共用它们：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
struct Paging {
    /// How many there can be
    #[graphql(default = 10, validator(maximum = 100))]
    first: i32,
    after: Option<ID>,
}

struct Query;

#[Object]
impl Query {
    async fn users(&self, name: Option<String>, #[graphql(flatten)] page: Paging) -> Vec<String> {
        // `users(name: String, first: Int! = 10, after: ID): [String!]!`
        todo!()
    }
}
```

每个参数都保留它在输入对象中的名称、描述、默认值、校验器、弃用信息、可见性和指令。输入对象本身不会出现在 schema 中，除非别处用到它。它可用于 `#[Object]`、`#[ComplexObject]`、`#[Subscription]`，可用于 `batch` 和 `derived` 字段，也可用于接口：`arg(name = "page", ty = "Paging", flatten)`，其中的名称不会出现在 schema 中。守卫或 `complexity` 可以用形参的名称使用该对象：`complexity = "page.first as usize"`。

- 带 `flatten` 的参数还可以有 `secret`（对每个字段都有效）、`validator` 和 `process_with`。其余的都写在字段上。
- 如果一个字段有两个同名的参数，`finish` 返回 `SchemaError::Duplicate`。
- oneof 输入对象不能展开：`finish` 返回 `SchemaError::FlattenedOneof`。指令的参数和实体 resolver 的参数也不能展开。
- 输入对象字段上的指令也必须允许用在 `ARGUMENT_DEFINITION` 上。
