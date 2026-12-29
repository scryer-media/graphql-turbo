---
title: SDL Export
---

`Schema::sdl()` returns the schema as a string in GraphQL Schema Definition Language (SDL). Save the string to a file for a client generator, or compare it with an expected schema in a [test](testing.md).

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn add(&self, u: i32, v: i32) -> i32 {
        u + v
    }
}

let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let expected = "type Query {\n\tadd(u: Int!, v: Int!): Int!\n}\n\n";
assert!(schema.sdl().starts_with(expected));
```

With the feature `incremental-delivery`, the definitions of `@defer` and `@stream` follow the types, and introspection lists the two as well. That is so for each schema of the program, whether or not its clients use them. Cargo builds a crate once with all features that any crate of the build asks for, so a dependency that activates the feature adds them to your SDL too. The SDL for federation does not have them.

The definition `schema { … }` is only there if it says something: a description, or an operation type with another name than `Query`, `Mutation` or `Subscription`.

## Options

`Schema::sdl_with_options` takes `SDLExportOptions`:

| Method | |
| --- | --- |
| `sorted_fields`, `sorted_arguments`, `sorted_enum_items` | Sort these by name, so that a move in the Rust code changes nothing. |
| `use_space_ident` | Indent with spaces instead of tabs. |
| `indent_width` | How many spaces, 2 by default. |
| `prefer_single_line_descriptions` | Write a description of one line on one line. |
| `include_builtin_directives` | Write the definitions of the directives that every schema has, such as `@skip` and `@deprecated`. They are left out otherwise, and a tool that does not know them needs them. |
| `federation` | Write the schema of a [subgraph](apollo_federation.md). |
| `compose_directive` | Write `@composeDirective` for the custom directives that ask for it. |

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let options = SDLExportOptions::new()
    .sorted_fields()
    .use_space_ident()
    .indent_width(4);
let sdl = schema.sdl_with_options(options);
assert!(sdl.contains("    version: String!"));
```

## A build without the resolvers

If a program only exports SDL, build it without the default `resolvers` feature. The macros omit resolver implementations, guards, validators and complexity calculations while retaining the schema descriptions and signatures. This build cannot execute operations.

Give your crate a feature of the same name, and put what only the resolvers use under it:

```toml
[features]
default = ["resolvers"]
resolvers = [
    "graphql-turbo/resolvers",
    "graphql-turbo/serde_json",
    "dep:app",
]

[dependencies]
graphql-turbo = { version = "2.0.0", default-features = false }
app = { path = "../app", optional = true }
```

```shell
cargo run --bin export-schema --no-default-features > schema.graphql
```

- Resolvers without their bodies leave much unused: `#![cfg_attr(not(feature = "resolvers"), allow(unused))]` silences the warnings.
- What the signature of a resolver, a field or a default names has to be there in both builds. What only a body names does not.
- Everything that executes a request is not there: `Schema::execute`, `Request`, `Response`, the extensions and the module `http`. Nor are the `From` impls of unions and interfaces, and the getters. Code outside of the resolvers that uses them needs a `#[cfg(feature = "resolvers")]`.
- If any crate of the build turns `resolvers` on, it is on for all. The integrations do, so keep these out of the export.

The [documentation of the crate](https://docs.rs/graphql-turbo/latest/graphql_turbo/#writing-the-schema-to-a-file) has an example with all of this. A server does not compile without the feature, so none can be built that way by mistake.
