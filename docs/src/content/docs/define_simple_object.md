---
title: SimpleObject
---

`SimpleObject` directly maps all the fields of a struct to GraphQL object.
If you don't require automatic mapping of fields, see [Object](define_complex_object.md).

The example below defines an object `MyObject` which includes the fields `a` and `b`. `c` will be not mapped to GraphQL as it is labelled as `#[graphql(skip)]`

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

## User-defined resolvers

Sometimes most of the fields of a GraphQL object simply return the value of the structure member, but a few
fields are calculated. In this case, the [Object](define_complex_object.md) macro cannot be used unless you hand-write all the resolvers.

The `ComplexObject` macro works in conjunction with the `SimpleObject` macro. The `SimpleObject` derive macro defines
the non-calculated fields, where as the `ComplexObject` macro let's you write user-defined resolvers for the calculated fields.

Resolvers added to `ComplexObject` adhere to the same rules as resolvers of [Object](define_complex_object.md).

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
#[graphql(complex)] // NOTE: If you want the `ComplexObject` macro to take effect, this `complex` attribute is required.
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

## Used for both input and output

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(input_name = "MyObjInput")] // Note: You must use the input_name attribute to define a new name for the input type, otherwise a runtime error will occur.
struct MyObj {
    a: i32,
    b: i32,
}
```

## Flatten fields

You can flatten fields by adding `#[graphql(flatten)]`, i.e.:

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

## Long lists

A resolver that returns thousands of objects usually makes all of them first, and then they are written to the answer. Each has memory of its own, and most of the time goes into finding it, filling it, reading it back and freeing it. `MadeLate` makes an object when it is written, and drops it before the next one is made, so they all use the same little memory:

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

The schema has the type that is made, so clients see no difference. It works wherever an object does, such as in the edges of a `Connection`. Two things to know: `make` runs again when an object is selected twice or one of its fields has to wait, so it should only build the object, and when the query selects a `#[graphql(batch)]` field, all objects are made first after all.
