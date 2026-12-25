---
title: Run time
---

## Keep the documents

Clients send the same queries again and again. By default each one is parsed, checked and planned for every request. With `document_cache`, the schema keeps the documents that were valid:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();
```

It keeps at most 1,024 documents and 32 MiB with everything that belongs to them, and no text of more than 128 KiB. A document that would take more than an eighth of the memory is not kept, and one that was not used for the longest time makes room for others. `DocumentCacheOptions` changes these numbers and can set a time after which a document is checked again.

Clients should send what changes as variables and not as part of the text, so that the text stays the same. With [persisted queries](persisted_queries.md) they send only a hash. Automatic ones turn this cache on by themselves.

## Load once for many objects

Most of the time of a request usually goes into waiting for a database. A [DataLoader](dataloader.md) or a [batch resolver](define_complex_object.md#resolve-a-field-for-many-objects-at-once) loads what the items of a list need with one call, and [look-ahead](context.md#selection--lookahead) tells a resolver what it need not load at all.

## Settings of the release profile

A release build splits each crate into 16 parts that are compiled side by side (`codegen-units`), and optimises across the parts of one crate but not across crates. Two settings change that:

```toml
[profile.release]
lto = "thin"
codegen-units = 1
```

`lto = "thin"` optimises across all crates of the program, so small functions of this library are inlined into your resolvers and the other way around. `codegen-units = 1` compiles each crate in one piece. Both make the build longer. They are settings of the program: what a library has in its `Cargo.toml` is not used.

How much they bring depends on your resolvers, so measure your program. `cargo xtask run-bench` in the repository counts the instructions of the benchmarks of the library with and without `codegen-units = 1`, on macOS.

## Building the schema

A schema is built once, when the server starts, and a clone of it shares everything. `finish` does what no request then has to do:

- It checks the schema, and returns a [`SchemaError`](migrating_from_async_graphql.md#the-schema-is-checked) for what a
  client could not use: a type that is missing or of the wrong kind, a name that is not valid or is there twice, an object
  without fields, an interface that is not implemented as it says, a default value that does not fit, or types and
  directives that need themselves without an end.
- It sorts the types by name, and notes for each field and argument where its type is, so that no request looks it up.

A test that builds the schema finds the same errors before a server starts. [Testing](testing.md) shows one.
