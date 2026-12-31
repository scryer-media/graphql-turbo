---
title: InputObject
---

Derive `InputObject` to group related arguments. For example, `coordinate` below contains both latitude and longitude, while `radius` stays a separate argument. Use [SimpleObject](define_simple_object.md) for output. A single Rust struct can also [serve both roles](define_simple_object.md#used-for-both-input-and-output).

A comment is the description of a field, and `#[graphql(name = "…")]` sets its name.

```rust
# extern crate graphql_turbo;
# #[derive(SimpleObject)]
# struct User { a: i32 }
use graphql_turbo::*;

#[derive(InputObject)]
struct Coordinate {
    latitude: f64,
    longitude: f64
}

struct Mutation;

#[Object]
impl Mutation {
    async fn users_at_location(&self, coordinate: Coordinate, radius: f64) -> Vec<User> {
        // Look them up in the database.
#       todo!()
    }
}
```

## Generic `InputObject`s

A generic input object needs a name for each type it is used with, as GraphQL has no generics. This one makes two types:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(InputObject)]
# struct SomeType { a: i32 }
# #[derive(InputObject)]
# struct SomeOtherType { a: i32 }
#[derive(InputObject)]
#[graphql(concrete(name = "SomeName", params(SomeType)))]
#[graphql(concrete(name = "SomeOtherName", params(SomeOtherType)))]
pub struct SomeGenericInput<T: InputType> {
    field1: Option<T>,
    field2: String
}
```

Each generic parameter has to be an `InputType`. The schema has:

```graphql
input SomeName {
  field1: SomeType
  field2: String!
}

input SomeOtherName {
  field1: SomeOtherType
  field2: String!
}
```

In a resolver or in another input object, it is a normal generic type:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(InputObject)]
# struct SomeType { a: i32 }
# #[derive(InputObject)]
# struct SomeOtherType { a: i32 }
# #[derive(InputObject)]
# #[graphql(concrete(name = "SomeName", params(SomeType)))]
# #[graphql(concrete(name = "SomeOtherName", params(SomeOtherType)))]
# pub struct SomeGenericInput<T: InputType> {
#     field1: Option<T>,
#     field2: String
# }
#[derive(InputObject)]
pub struct YetAnotherInput {
    a: SomeGenericInput<SomeType>,
    b: SomeGenericInput<SomeOtherType>,
}
```

`params()` takes several types, with a comma between them.

If it is an object as well, each concrete type needs a name for both:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject, InputObject)]
#[graphql(concrete(
    name = "SomeGenericTypeOut",
    input_name = "SomeGenericTypeIn",
    params(i32),
))]
pub struct SomeGenericType<T: InputType + OutputType> {
    field1: Option<T>,
    field2: String
}
```

## Redacting sensitive data

Mark what must not be in a log with `secret`:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
pub struct CredentialsInput {
    username: String,
    #[graphql(secret)]
    password: String,
}
```

It is `<secret>` in a log and in an error. With the feature `secrecy`, a field of the type `SecretString` or `SecretBox` is redacted without the mark. In a log, the value of an argument or input field that the schema does not have is `<secret>` too, as its name may be that of a secret one with a mistake in it.

## Flattening fields

`#[graphql(flatten)]` puts the fields of another input object in the place of a field:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
pub struct ChildInput {
    b: String,
    c: String,
}

#[derive(InputObject)]
pub struct ParentInput {
    a: String,
    #[graphql(flatten)]
    child: ChildInput,
}

// Is the same as

#[derive(InputObject)]
pub struct Input {
    a: String,
    b: String,
    c: String,
}
```

## The fields as arguments

`#[graphql(flatten)]` on an argument of a resolver makes the fields of an input object arguments of the field, so resolvers can share them:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
struct Paging {
    /// How many there can be
    #[graphql(default = 10, validator(maximum = 100))]
    first: i32,
    after: Option<ID>,
}

struct Query;

#[Object]
impl Query {
    async fn users(&self, name: Option<String>, #[graphql(flatten)] page: Paging) -> Vec<String> {
        // `users(name: String, first: Int! = 10, after: ID): [String!]!`
        todo!()
    }
}
```

Each argument has the name, description, default, validators, deprecation, visibility and directives of the field in the input object, which is not in the schema itself unless something else uses it. This works for `#[Object]`, `#[ComplexObject]`, `#[Subscription]`, for `batch` and `derived` fields, and for an interface: `arg(name = "page", ty = "Paging", flatten)`, where the name is not in the schema. A guard or a `complexity` can use the object by the name of the parameter: `complexity = "page.first as usize"`.

- With `flatten`, an argument can have `secret`, which is then so for each of the fields, `validator` and `process_with`. All else is said on the fields.
- If two arguments of a field have the same name, `finish` returns `SchemaError::Duplicate`.
- A oneof input object cannot be flattened: `finish` returns `SchemaError::FlattenedOneof`. Neither can an argument of a directive or of an entity resolver.
- A directive on a field of the input object has to be allowed on `ARGUMENT_DEFINITION` too.
