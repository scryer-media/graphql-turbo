---
title: Run time
---

## Keep the documents

By default, the schema parses, validates and plans documents for each request. Enable `document_cache` to reuse work for repeated documents. Send changing values as variables to keep the query text stable. Subscriptions that run at the same time [share their document](websockets.md#many-subscriptions-with-the-same-query) without this cache.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    fn item(&self, id: i32) -> String {
        format!("Item {id}")
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();

let query = "query Item($id: Int!) { item(id: $id) }";
for (id, expected) in [(5, "Item 5"), (8, "Item 8")] {
    let request = Request::new(query)
        .variables(Variables::from_value(value!({ "id": id })));
    let response = schema.execute(request).await.into_result().unwrap();
    assert_eq!(response.data, value!({ "item": expected }));
}
# }
```

The default cache holds up to 1,024 documents or 32 MiB, whichever limit it reaches first. It skips texts larger than 128 KiB and entries larger than one eighth of the memory budget. `DocumentCacheOptions` lets you change the limits and set an expiry time.

Both requests use the same query text. The second can reuse the cached document and plan. The schema still checks the new value of `$id` and calls `item` with `8`.

The document cache stores no response data. Automatic [persisted queries](persisted_queries.md) enable this cache and let clients send a hash in place of the query text. For HTTP response caching, see [Cache control](cache_control.md).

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
