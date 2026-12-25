---
title: 接口 (Interface)
---

用接口让客户端直接选择共有字段。例如 `Circle` 和 `Square` 都提供 `area`。如果需要客户端按具体类型选择字段，可以使用[联合](define_union.md)。

给枚举派生 `Interface`，每个实现接口的对象对应一个变体。在枚举上声明共有字段。每个字段都调用具体对象的方法，因此参数和返回类型需要匹配。用 `.into()` 将对象转换为接口枚举。

对于 `SimpleObject`，添加 `#[graphql(getters)]` 来生成接口调用的方法。

默认情况下，`name` 指定 Rust 方法名，宏将它转换为驼峰形式的 GraphQL 字段名。要自定义名称，请用 `method` 指定 Rust 方法，用 `name` 指定最终的 GraphQL 字段名。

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
