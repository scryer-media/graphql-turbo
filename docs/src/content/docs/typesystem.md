---
title: Type System
---

Choose a type by how the client uses it. Object fields produce output. Arguments accept input. Scalars and enums work in both directions.

| GraphQL | Rust |
| --- | --- |
| Object | Derive [`SimpleObject`](define_simple_object.md) for stored fields. Use [`Object`](define_complex_object.md) on an `impl` for methods that compute fields. |
| Enum | An enum with [`Enum`](define_enum.md) |
| Interface | An enum of the objects that implement it, with [`Interface`](define_interface.md) |
| Union | An enum of its objects, with [`Union`](define_union.md) |
| Input object | A struct with [`InputObject`](define_input_object.md) |
| Input object of which one field is set | An enum with [`OneofObject`](define_one_of_object.md) |
| Scalar | [Many types](scalars.md), and your own with [`Scalar`](custom_scalars.md) |
| List | `Vec<T>`, slices, arrays and the sets of the standard library |

Read list types from the inside out. `!` means the value at that level must be present. Wrap the item, the list or both in `Option` to allow `null`. An empty list `[]` is valid in all four cases.

| Rust | GraphQL | List can be null | Item can be null |
| --- | --- | --- | --- |
| `Vec<i32>` | `[Int!]!` | No | No |
| `Vec<Option<i32>>` | `[Int]!` | No | Yes |
| `Option<Vec<i32>>` | `[Int!]` | Yes | No |
| `Option<Vec<Option<i32>>>` | `[Int]` | Yes | Yes |

If a field fails, these same boundaries determine [which part of the response becomes null](error_handling.md).

Names follow the habits of both languages: a field `first_name` in Rust is `firstName` in GraphQL, and an enum value `NewHope` is `NEW_HOPE`. `#[graphql(name = "…")]` sets a name, and `rename_fields` or `rename_args` the rule for all of a type. A comment with `///` is the description.
