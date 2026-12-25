---
title: 输入对象 (InputObject)
---

你可以定义一个对象作为参数类型，GraphQL 称之为`Input Object`，输入对象的定义方式和[简单对象](define_simple_object.md)很像，不同的是，简单对象只能用于输出，而输入对象只能用于输入。

你也可以通过可选的`#[graphql]`属性来给字段添加描述，重命名。

```rust
# extern crate graphql_turbo;
# #[derive(SimpleObject)]
# struct User { a: i32 }
use graphql_turbo::*;

#[derive(InputObject)]
struct Coordinate {
    latitude: f64,
    longitude: f64,
}

struct Mutation;

#[Object]
impl Mutation {
    async fn users_at_location(&self, coordinate: Coordinate, radius: f64) -> Vec<User> {
        // 将坐标写入数据库
        // ...
#       todo!()
    }
}
```

## 泛型

如果你希望其它类型能够重用`InputObject`，则可以定义泛型的`InputObject`，并指定具体的类型。

在下面的示例中，创建了两种`InputObject`类型：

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

注意：每个泛型参数必须实现`InputType`，如上所示。

生成的 SDL 如下：

```gql
input SomeName {
  field1: SomeType
  field2: String!
}

input SomeOtherName {
  field1: SomeOtherType
  field2: String!
}
```

在其它`InputObject`中使用具体的泛型类型：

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

你可以将多个通用类型传递给`params()`，并用逗号分隔。

如果你还希望实现`OutputType`，则需要显式声明具体类型的输入和输出类型名称，如下所示：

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

如果输入中的某一部分是敏感数据，不应该显示出来，可以用`secret`标记它。例如：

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

它在日志和错误中显示为`<secret>`。启用特性`secrecy`后，类型为`SecretString`或`SecretBox`的字段不需要标记也会被隐藏。

## 展开字段

你可以给字段添加`#[graphql(flatten)]`，把该字段类型中的键内联到它的父对象中。例如：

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

// 等同于

#[derive(InputObject)]
pub struct Input {
    a: String,
    b: String,
    c: String,
}
```
