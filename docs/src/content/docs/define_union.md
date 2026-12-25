---
title: Union
---

Use a union when a field can return one of several object types. Derive `Union` on a Rust enum with one variant per object. The schema exposes the possible types, even when they share no fields.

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
<figcaption>Selecting area on a Shape</figcaption>
<div class="pair">
<div><b>Interface declaring area</b><samp>{ area }</samp><br>Every implementation of the interface provides this field.</div>
<div><b>Union of Circle and Square</b><samp>{ __typename<br>... on Circle { area }<br>... on Square { area } }</samp></div>
</div>
</figure>

Even though both objects define `area`, the union itself declares no fields. Use inline fragments to select each object's fields and `__typename` to identify the result. Compare the [interface example](define_interface.md).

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
