---
title: 简单对象 (SimpleObject)
---

如果返回值已经保存在结构体中，派生 `SimpleObject` 即可。宏会暴露所有未标记 `#[graphql(skip)]` 的字段。需要计算的字段可以用[对象](define_complex_object.md)定义，也可以按下文所示组合 `SimpleObject` 和 `ComplexObject`。

下面的对象 `MyObject` 有字段 `a` 和 `b`。`c` 标记了 `#[graphql(skip)]`，所以不在模式中。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

#[derive(SimpleObject)]
struct MyObject {
    /// Value a
    a: i32,

    /// Value b
    b: i32,

    #[graphql(skip)]
    c: i32,
}
```

## 自定义 Resolver

如果对象的大多数字段就是结构体的字段，只有少数需要计算，可以用 `SimpleObject` 定义前者，用 `ComplexObject` 定义后者。`ComplexObject` 中的 Resolver 与[对象](define_complex_object.md)中的规则相同。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(complex)] // Without this, the resolvers below are not in the schema.
struct MyObj {
    a: i32,
    b: i32,
}

#[ComplexObject]
impl MyObj {
    async fn c(&self) -> i32 {
        self.a + self.b
    }
}
```

## 同时用于输入和输出

对象和输入对象在 GraphQL 中是两个类型，所以需要两个名称。如果两者同名，`finish()` 返回 `SchemaError`。`input_name` 设置输入对象的名称：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(input_name = "MyObjInput")]
struct MyObj {
    a: i32,
    b: i32,
}
```

`input_name_suffix` 则在对象的名称后加上后缀，这里是 `PlaceInput`：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(input_name_suffix = "Input")]
struct Place {
    x: i32,
}
```

## 展开字段

`#[graphql(flatten)]` 用另一个对象的字段代替该字段：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
pub struct ChildObject {
    b: String,
    c: String,
}

#[derive(SimpleObject)]
pub struct ParentObject {
    a: String,
    #[graphql(flatten)]
    child: ChildObject,
}

// Is the same as

#[derive(SimpleObject)]
pub struct Object {
    a: String,
    b: String,
    c: String,
}
```

## 很长的列表

返回几千个对象的 Resolver 通常会先创建所有对象，然后再把它们写入响应。每个对象都有自己的内存，大部分时间花在分配、填充、读回和释放这些内存上。`MadeLate` 在写入对象时才创建它，并在创建下一个对象之前释放它，因此所有对象使用同一小块内存：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User {
    name: String,
}

struct UserRow {
    name: &'static str,
}

impl MakeOutput for UserRow {
    type Output = User; // or `Result<User>`, if making it can fail

    fn make(&self) -> User {
        User { name: self.name.to_uppercase() }
    }
}

struct Query;

#[Object]
impl Query {
    async fn users(&self) -> Vec<MadeLate<UserRow>> {
        vec![MadeLate(UserRow { name: "ada" }), MadeLate(UserRow { name: "bo" })]
    }
}
```

模式中的类型就是所创建的类型，所以客户端看不到任何区别。凡是可以使用对象的地方都可以使用它，例如 `Connection` 的边。有两点需要知道：如果一个对象被查询了两次，或者它的某个字段需要等待，`make` 会再次运行，所以它应该只创建对象；如果查询中有 `#[graphql(batch)]` 字段，则仍然会先创建所有对象。
