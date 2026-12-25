---
title: 接口 (Interface)
---

接口是多个对象共有的一组字段。在 Rust 中它是一个枚举，每个这样的对象对应一个成员，另外还有字段的列表。

接口的字段调用对象中同名的方法，所以参数和类型必须与那里相同。每个对象都实现了 `From`，因此 `into()` 把对象变成接口。

`SimpleObject` 的字段没有方法。加上 `#[graphql(getters)]` 后就有了。

`name` 是方法的名称，字段的名称是它的驼峰形式。要给字段另取名称，请同时指定两者：这时 `name` 就是模式中的名称，不作改变，`method` 是方法的名称。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Circle {
    radius: f32,
}

#[Object]
impl Circle {
    async fn area(&self) -> f32 {
        std::f32::consts::PI * self.radius * self.radius
    }

    async fn scale(&self, s: f32) -> Shape {
        Circle { radius: self.radius * s }.into()
    }

    #[graphql(name = "short_description")]
    async fn short_description(&self) -> String {
        "Circle".to_string()
    }
}

struct Square {
    width: f32,
}

#[Object]
impl Square {
    async fn area(&self) -> f32 {
        self.width * self.width
    }

    async fn scale(&self, s: f32) -> Shape {
        Square { width: self.width * s }.into()
    }

    #[graphql(name = "short_description")]
    async fn short_description(&self) -> String {
        "Square".to_string()
    }
}

#[derive(Interface)]
#[graphql(
    field(name = "area", ty = "f32"),
    field(name = "scale", ty = "Shape", arg(name = "s", ty = "f32")),
    field(name = "short_description", method = "short_description", ty = "String")
)]
enum Shape {
    Circle(Circle),
    Square(Square),
}
```

## 手动注册接口

模式包含从它的查询、变更和订阅能够到达的类型。这里没有任何东西返回 `MyInterface`，所以它不在模式中，尽管 `MyObject` 是它的对象之一：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(Interface)]
#[graphql(
    field(name = "name", ty = "String"),
)]
enum MyInterface {
    MyObject(MyObject),
}

#[derive(SimpleObject)]
#[graphql(getters)]
struct MyObject {
    name: String,
}

struct Query;

#[Object]
impl Query {
    async fn obj(&self) -> MyObject {
        todo!()
    }
}

type MySchema = Schema<Query, EmptyMutation, EmptySubscription>;
```

`register_output_type` 添加它，这样 `MyObject` 在模式中就实现了它：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(Interface)]
# #[graphql(field(name = "name", ty = "String"))]
# enum MyInterface { MyObject(MyObject) }
# #[derive(SimpleObject)]
# #[graphql(getters)]
# struct MyObject { name: String, }
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }

Schema::build(Query, EmptyMutation, EmptySubscription)
    .register_output_type::<MyInterface>()
    .finish().unwrap();
```
