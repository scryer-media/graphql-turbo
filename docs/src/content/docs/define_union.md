---
title: Union
---

A union is one of several objects, which need not have a field in common. It is written like an [`Interface`](define_interface.md), without the list of fields:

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

## Flattening nested unions

The members of a union are objects, and not other unions. `#[graphql(flatten)]` on a member that is a union takes its members instead:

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

This is the same as:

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
