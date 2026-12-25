---
title: 联合 (Union)
---

当一个字段可能返回多种对象时，可以使用联合。给 Rust 枚举派生 `Union`，每种对象对应一个变体。这些对象可以没有共同字段。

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
# struct Query;
# #[Object]
# impl Query {
#     fn shape(&self) -> Shape { Square { width: 3.0 }.into() }
# }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# let result = schema.execute("{ shape { __typename ... on Circle { area } ... on Square { area } } }").await;
# assert_eq!(result.data, value!({"shape": {"__typename": "Square", "area": 9.0}}));
# assert!(schema.execute("{ shape { area } }").await.is_err());
# }
```

<figure class="diagram">
<figcaption>选择 Shape 的 area 字段</figcaption>
<div class="pair">
<div><b>声明了 area 的接口</b><samp>{ area }</samp><br>接口的所有实现都提供此字段。</div>
<div><b>由 Circle 和 Square 组成的联合</b><samp>{ __typename<br>... on Circle { area }<br>... on Square { area } }</samp></div>
</div>
</figure>

即使两个对象都有 `area`，联合本身也没有声明这个字段。用内联片段选择每种对象的字段，用 `__typename` 判断返回的类型。可以对照[接口示例](define_interface.md)。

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
