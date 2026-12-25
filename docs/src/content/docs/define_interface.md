---
title: Interface
---

Use an interface to let clients select shared fields directly. For example, `Circle` and `Square` both expose `area`. If clients must select fields by concrete type, consider a [union](define_union.md).

Derive `Interface` on an enum with one variant for each implementing object. Declare the shared fields on the enum. Each field calls a method on the concrete object, so the arguments and return type must match. Convert an object to the enum with `.into()`.

For a `SimpleObject`, add `#[graphql(getters)]` to generate the methods that the interface calls.

By default, `name` identifies the Rust method and the macro converts it to camelCase for GraphQL. To override the field name, set `method` to the Rust method and `name` to the exact GraphQL spelling.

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

## Register the interface manually

The schema has the types that can be reached from its query, mutation and subscription. Here nothing returns `MyInterface`, so it is not in the schema, though `MyObject` is one of its objects:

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

`register_output_type` adds it, and `MyObject` implements it in the schema then:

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
