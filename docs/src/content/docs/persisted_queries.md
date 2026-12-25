---
title: Persisted queries
---

Clients can identify a GraphQL document by its SHA-256 hash. This shortens requests, especially when a query would otherwise fill a `GET` URL. The hash identifies the document. Variables still travel with each request.

This needs the feature `persisted-queries`. It works the same for `POST` and `GET` requests, WebSockets, and static and dynamic schemas.

A request names a query in its extensions, with the hash in hexadecimal digits:

```json
{
  "variables": { "id": 5 },
  "extensions": {
    "persistedQuery": { "version": 1, "sha256Hash": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38" }
  }
}
```

## Modes

`SchemaBuilder::persisted_queries` picks one of three:

- `PersistedQueries::Off`, the default, runs every query from its text.
- `PersistedQueries::Automatic` lets clients register their queries. A client sends the hash alone first. If the server does not know it, the client sends the hash with the text, and the server registers the query if it is valid.
- `PersistedQueries::Allowlist` runs only the queries of a list that you load. It is the mode for an API that only your own clients use.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
use graphql_turbo::persisted_queries::PersistedQueries;

# struct Query;
# #[Object]
# impl Query {
#     async fn version(&self) -> &str { "1.0" }
# }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Automatic { store: None })
    .document_cache(DocumentCacheOptions {
        entries: 2_000,
        ..Default::default()
    })
    .finish().unwrap();
```

<figure class="diagram">
<figcaption>Automatic registration on a cache miss</figcaption>
<div class="endpoints"><span>Client</span> <span>Server</span></div>
<div class="wire"><span>Client · Hash only</span></div>
<div class="wire back"><span>Server · PERSISTED_<wbr>QUERY_<wbr>NOT_<wbr>FOUND</span></div>
<div class="wire"><span>Client · Hash + query text</span></div>
<div class="wire back"><span>Server · Result after validation and execution</span></div>
<div class="wire"><span>Client · Same hash, new variables</span></div>
<div class="wire back"><span>Server · Result for the new variables</span></div>
</figure>

This exchange assumes the document fits in the cache. A server may evict it later, so handle a miss even after a successful registration. With a strict allowlist, clients cannot register new operations this way.

## What is kept

Registered queries are in the document cache of the schema, checked and planned, next to the queries that clients send as text. `DocumentCacheOptions` limits their number, the bytes they take with everything that belongs to them, the length of one text, and the time they are kept. Without `document_cache`, there are at most 1,024 entries and 32 MiB, a text has at most 128 KiB, and there is no limit of time.

Both kinds share these limits. When all of it is too much, the kind that has more than half gives up the query that was used longest ago. So queries that clients send as text cannot push out the registered ones from their half, however many there are.

Several servers can share the texts of registered queries through a `QueryStore`. A server asks it for a hash it does not have itself, and checks what it gets like a query from a client.

```rust
# extern crate graphql_turbo;
# use std::{collections::HashMap, sync::{Arc, Mutex}};
# use graphql_turbo::*;
use graphql_turbo::{
    extensions::BoxFuture,
    persisted_queries::{QueryHash, QueryStore},
};

struct Shared(Mutex<HashMap<[u8; 32], Arc<str>>>);

impl QueryStore for Shared {
    fn get<'a>(&'a self, hash: &'a QueryHash) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let texts = self.0.lock().ok()?;
            texts.get(hash.as_bytes()).map(|text| text.to_string())
        })
    }

    fn set(&self, hash: QueryHash, query: Arc<str>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(mut texts) = self.0.lock() {
                texts.insert(*hash.as_bytes(), query);
            }
        })
    }
}
```

## A list of queries

`Schema::load_persisted_queries` takes the list. It can be a manifest of this shape, which `PersistedQueryManifest` reads from JSON:

```json
{
  "version": 1,
  "hash": "sha256",
  "operations": [
    { "id": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38", "name": "Typename", "body": "{__typename}" }
  ]
}
```

The `id` is the hash of the `body`, and `name` is only there for the errors. Other fields are ignored.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#     async fn version(&self) -> &str { "1.0" }
# }
use graphql_turbo::persisted_queries::{PersistedQueries, PersistedQueryManifest};

# fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Allowlist { ad_hoc: false })
    .finish().unwrap();

# let file = br#"{
#   "version": 1,
#   "operations": [{
#     "id": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38",
#     "name": "Typename",
#     "body": "{__typename}"
#   }]
# }"#;
let manifest: PersistedQueryManifest = json::from_slice(file)?;
schema.load_persisted_queries(manifest)?;
# Ok(())
# }
```

`PersistedOperation::new(name, body)` works out the `id`, and `PersistedQueryManifest::to_json` or `write_json` writes the manifest. The operations are sorted by their `id`, so the same operations always give the same file.

A schema does not give the texts back. `PersistedQueryManifest::into_list` makes a `PersistedQueryList`, which has the operation for a `QueryHash` in `get`, and all of them in `iter`. A clone of it shares the operations.

Every operation is checked against the schema and its limits. If one is wrong, `load_persisted_queries` returns a `LoadError` that names each of them with the cause, and the list that was loaded before stays. A running server can load a new list at any time, which takes the place of the old one as a whole. Until the first list is loaded, every query is refused.

A client can send a listed query by its hash or as text. With `ad_hoc: true` any other text runs as well, which is handy during development.

## Errors

A refused request has one error with a `code` in its extensions, and a `Cache-Control` header that keeps it out of caches:

| Code | Cause |
|---|---|
| `PERSISTED_QUERY_NOT_FOUND` | The hash is unknown. The client sends the text with it. |
| `PERSISTED_QUERY_NOT_SUPPORTED` | The mode is `Off`, and there is no text. |
| `PERSISTED_QUERY_HASH_MISMATCH` | The hash is not the one of the text. |
| `PERSISTED_QUERY_NOT_IN_LIST` | The query is not in the list. |
| `PERSISTED_QUERY_INVALID` | `persistedQuery` does not have the form above, or its `version` is not 1. |

## GET requests and CDNs

A `GET` request with a hash has a short URL that is the same for every client: `?extensions={"persistedQuery":{"version":1,"sha256Hash":"…"}}&variables={"id":5}`, with both values percent-encoded. A CDN can keep the answer if it has a `Cache-Control` header, which the integrations set from the [cache control](cache_control.md) of the fields. With `RequestOptions::conditional_get` it also has an `ETag`, and [a client that has the answer](cache_control.md#requests-for-what-has-changed) gets it with no body.

A `GET` request only executes queries, also from a hash. It needs the header `x-graphql-turbo-preflight` or `apollo-require-preflight`, or a JSON content type. The CDN has to pass that header on, and does not need it in its cache key.

## Counting

The method `persisted_query` of an [extension](extensions_inner_working.md) is called with a `PersistedQueryEvent`: `Hit`, `Miss`, `Registered`, or `Refused` with the reason. The texts of queries are not part of it.

## Hashing

SHA-256 uses the instructions that AArch64 and x86-64 processors have for it. An x86-64 processor without them runs portable code.
