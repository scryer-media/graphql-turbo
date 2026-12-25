---
title: Type System
---

Each kind of type in GraphQL has a macro that makes it from a Rust type:

| GraphQL | Rust |
| --- | --- |
| Object | A struct with [`SimpleObject`](define_simple_object.md), whose fields are the fields, or any type with [`Object`](define_complex_object.md), whose methods are |
| Enum | An enum with [`Enum`](define_enum.md) |
| Interface | An enum of the objects that implement it, with [`Interface`](define_interface.md) |
| Union | An enum of its objects, with [`Union`](define_union.md) |
| Input object | A struct with [`InputObject`](define_input_object.md) |
| Input object of which one field is set | An enum with [`OneofObject`](define_one_of_object.md) |
| Scalar | [Many types](scalars.md), and your own with [`Scalar`](custom_scalars.md) |
| List | `Vec<T>`, slices, arrays and the sets of the standard library |

A type is non-null, `T!`, unless it is an `Option<T>`.

Names follow the habits of both languages: a field `first_name` in Rust is `firstName` in GraphQL, and an enum value `NewHope` is `NEW_HOPE`. `#[graphql(name = "…")]` sets a name, and `rename_fields` or `rename_args` the rule for all of a type. A comment with `///` is the description.
