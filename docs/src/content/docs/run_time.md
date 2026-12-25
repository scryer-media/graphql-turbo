---
title: Run time
---

## Settings of the release profile

A release build splits each crate into 16 parts that are compiled side by side (`codegen-units`), and optimises across the
parts of one crate but not across crates. Two settings change that:

```toml
[profile.release]
lto = "thin"
codegen-units = 1
```

`lto = "thin"` optimises across all crates of the program, so small functions of this library are inlined into your resolvers
and the other way around. `codegen-units = 1` compiles each crate in one piece. What both do to the instructions that a
request takes, against a build without them, with rustc 1.97.1 on an Apple M5 Max:

| Request                             | `codegen-units = 1` | `lto = "thin"` |  Both |
|-------------------------------------|--------------------:|---------------:|------:|
| 100 fields without arguments        |               -0.3% |          -1.6% | -2.2% |
| 100 fields with an `Int` argument   |               +1.2% |          -0.9% | +0.1% |
| 100 fields with a `String` argument |               +3.1% |          -2.4% | -2.2% |
| 100 objects of a `MergedObject`     |               -0.5% |          -4.1% | -4.0% |
| 100 plain structs, `__typename` each |               +0.1% |          -0.5% |  0.0% |
| Parsing a query                     |               +0.7% |          -3.8% | -5.1% |

So `codegen-units = 1` alone does little here. Thin LTO is worth its longer build for a server, and adding the other to it
changes little. They are settings of the program: what a library has in its `Cargo.toml` is not used. Your own resolvers may
gain more or less, so measure your program.

`cargo xtask run-bench` in the repository counts the instructions of some 30 requests with and without
`codegen-units = 1`.

## Building the schema

A schema is built once, when the server starts, and a clone of it shares everything. `finish` does more there than that of
`async-graphql`, which takes the types as they are:

- It checks the schema, and returns a [`SchemaError`](migrating_from_async_graphql.md#the-schema-is-checked) for what a
  client could not use: a type that is missing or of the wrong kind, a name that is not valid or is there twice, an object
  without fields, an interface that is not implemented as it says, a default value that does not fit, or types and
  directives that need themselves without an end.
- It sorts the types by name, and notes for each field and argument where its type is, so that no request looks it up.

For the schema of `benches/versus` in the repository that is about a fifth of the instructions that building it takes. All
of it together takes 0.54 million instructions, and 0.91 million with `async-graphql`. No request pays for it, so there is
nothing to turn off. A test that builds the schema finds the same errors before a server starts.
