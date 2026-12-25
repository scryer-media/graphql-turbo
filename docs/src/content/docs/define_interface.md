---
title: Interface
---

An interface is a set of fields that several objects have. In Rust it is an enum with a variant for each of these objects, and a list of the fields.

A field of the interface calls the method of the object with the same name, so its arguments and its type have to be the same as there. `From` is implemented for each object, so `into()` makes the interface of it.

A `SimpleObject` has no methods for its fields. With `#[graphql(getters)]` it gets them.

`name` is the name of the method, and the field has that name in camelCase. For another name of the field, give both: `name` is then the name in the schema as you write it, and `method` that of the method.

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
