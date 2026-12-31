---
title: Cargo features
---

The default features are `resolvers` and `serde_json`. This example adds batching on Tokio, the GraphiQL editor and support for the `uuid` crate.

```toml
[dependencies]
graphql-turbo = { version = "2.1.0", features = ["dataloader", "tokio", "graphiql", "uuid"] }
```

## Requests

| Feature | |
| --- | --- |
| `multipart` | Accept [uploaded files](query_and_mutation.md#file-uploads), and keep them in memory. |
| `tempfile` | The same, with the files in temporary files. Includes `multipart`. |
| `persisted-queries` | [Persisted queries](persisted_queries.md), and [`ETag` for `GET` requests](cache_control.md#requests-for-what-has-changed). |
| `graphiql` | The page of [GraphiQL](graphiql.md). |

## The schema

| Feature | |
| --- | --- |
| `resolvers` | All that executes a request. On by default. A build without it [only writes the schema](sdl_export.md#a-build-without-the-resolvers). |
| `dynamic-schema` | [Schemas that are built at run time](dynamic_schema.md). |
| `incremental-delivery` | `@defer` and `@stream` for queries and mutations, after a draft of the specification. See [HTTP requests](http_requests.md#responses-in-parts). |
| `shared-subscriptions` | Resolves an event of a subscription [once for many subscribers](subscription.md#one-event-for-many-subscribers). |
| `dataloader` | [DataLoader](dataloader.md). |
| `tokio` | Provides `TokioSpawner` and `TokioTimer`, for a loader or a hub of shared subscriptions on Tokio. Enable `dataloader` or `shared-subscriptions` separately. |
| `regex` | The [validator](input_value_validators.md) `regex`. |
| `grow-stack` | Adds to the stack for [requests that are nested deeper](limits.md#deeper-requests). It needs a C compiler. |

## Scalars

[Scalars](scalars.md) has their formats.

| Feature | |
| --- | --- |
| `time` | `UtcDateTime`, `Timestamp`, `OffsetDateTime`, `Date`, `Time`, `PrimitiveDateTime` and `Duration` of `time` 0.3. |
| `jiff` | `Timestamp`, `ZonedDateTime`, `civil::Date`, `civil::Time`, `civil::DateTime`, `SignedDuration`, `Span` and `tz::TimeZone` of `jiff` 1. |
| `chrono` | `DateTime`, `NaiveDate`, `NaiveTime` and `NaiveDateTime` of `chrono`. |
| `chrono-duration` | `Duration` of `chrono`. |
| `chrono-local` | `DateTime<Local>` in a build without `resolvers`, which has it anyway. |
| `chrono-tz` | `Tz` of `chrono-tz`. |
| `uuid`, `url`, `bytes`, `secrecy` | The types of these crates. `resolvers` turns on `bytes`. |
| `decimal` | `Decimal` of the crate `rust_decimal`. |
| `big-numbers` | `BigInt` and `BigDecimal`. |
| `string_number` | `StringNumber`. |

New types are added for `time` and `jiff` only. The features for `chrono` and `chrono-tz`, which are no longer maintained, stay and keep working. [Dates and times of other crates](scalars.md#dates-and-times-of-other-crates) has the scalar and the text of each type.

## Extensions

| Feature | |
| --- | --- |
| `apollo_tracing`, `log`, `tracing` | One [extension](extensions_available.md) each. |

## JSON

| Feature | |
| --- | --- |
| `serde_json` | Read and write JSON with `serde_json`, and convert from and to its types. On by default. |
| `sonic-rs` | Read and write JSON with `sonic-rs`, also when `serde_json` is on. |
| `raw_value` | Write a `RawValue` of `serde_json` as it is. |

To build without `serde_json`:

```toml
[dependencies]
graphql-turbo = { version = "2.1.0", default-features = false, features = ["resolvers", "sonic-rs"] }
graphql-turbo-axum = { version = "2.1.0", default-features = false, features = ["sonic-rs"] }
```

## Hash tables

The tables use `foldhash`. `hash-rapidhash` takes `rapidhash` for them, and `hash-siphash` the hash of the standard library, also when both are on.

## The other crates

| Crate | Features |
| --- | --- |
| `graphql-turbo-axum` | `serde_json` (default), `sonic-rs`, `incremental-delivery`, `ws` |
| `graphql-turbo-actix-web` | `serde_json` (default), `sonic-rs`, `incremental-delivery`, `ws` |
| `graphql-turbo-extras` | `email-address` and `serde_json` (default), `sonic-rs`, `opentelemetry` |
