---
title: SimpleObject
---

Derive `SimpleObject` when the values you want to return are already stored in a struct. The macro exposes each field unless you mark it with `#[graphql(skip)]`. For computed fields, use an [Object](define_complex_object.md) or combine `SimpleObject` with `ComplexObject` as shown below.

The object `MyObject` below has the fields `a` and `b`. `c` is not in the schema, because of `#[graphql(skip)]`.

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

If most fields of an object are those of the struct and a few are computed, use `SimpleObject` for the first and `ComplexObject` for the others. The resolvers in a `ComplexObject` follow the rules of those in an [Object](define_complex_object.md).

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

## Used for both input and output

An object and an input object are two types in GraphQL, so they need two names. With one name for both, `finish()` returns a `SchemaError`. `input_name` sets that of the input object:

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

`input_name_suffix` does the same with a suffix on the name of the object, here `PlaceInput`:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(input_name_suffix = "Input")]
struct Place {
    x: i32,
}
```

## Flatten fields

`#[graphql(flatten)]` puts the fields of another object in the place of a field:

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
