---
title: 联合 (Union)
---

联合是多个对象之一，这些对象不必有共同的字段。它的写法与[接口](define_interface.md)相同，只是没有字段的列表：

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
}

#[derive(Union)]
enum Shape {
    Circle(Circle),
    Square(Square),
}
```

## 展开嵌套的联合

联合的成员是对象，不能是其他联合。如果成员是联合，加上 `#[graphql(flatten)]` 会改用它的各个成员：

```rust
# extern crate graphql_turbo;
#[derive(graphql_turbo::Union)]
pub enum TopLevelUnion {
    A(A),

    #[graphql(flatten)]
    B(B),
}

#[derive(graphql_turbo::SimpleObject)]
pub struct A {
    a: i32,
    // ...
}

#[derive(graphql_turbo::Union)]
pub enum B {
    C(C),
    D(D),
}

#[derive(graphql_turbo::SimpleObject)]
pub struct C {
    c: i32,
    // ...
}

#[derive(graphql_turbo::SimpleObject)]
pub struct D {
    d: i32,
    // ...
}
```

这等同于：

```rust
# extern crate graphql_turbo;
# #[derive(graphql_turbo::SimpleObject)]
# struct A { a: i32 }
# #[derive(graphql_turbo::SimpleObject)]
# struct C { c: i32 }
# #[derive(graphql_turbo::SimpleObject)]
# struct D { d: i32 }
#[derive(graphql_turbo::Union)]
pub enum TopLevelUnion {
    A(A),
    C(C),
    D(D),
}
```
