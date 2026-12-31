---
title: Extensions available
---

| Extension | Feature |
| --- | --- |
| `extensions::Analyzer` | always there |
| `extensions::ApolloTracing` | `apollo_tracing` |
| `extensions::LimitReport` | always there |
| `extensions::Logger` | `log` |
| `extensions::Tracing` | `tracing` |
| `graphql_turbo_extras::OpenTelemetry` | `opentelemetry` of the crate `graphql-turbo-extras` |

A schema can [share the events of a subscription](subscription.md#one-event-for-many-subscribers) with each of these but `ApolloTracing`, as each response has the times of its own resolvers there. `Tracing` then has the spans of the fields once for a shared event, and `OpenTelemetry` has none of them, as the event belongs to no single request.

## Analyzer

Register `extensions::Analyzer` to include `extensions.analyzer.depth` and `extensions.analyzer.complexity` in the response. To reject an operation based on those costs, set [schema limits](depth_and_complexity.md).

## Apollo Tracing

It adds the time that each resolver took to the extensions of the response, in the [format of Apollo Tracing](https://github.com/apollographql/apollo-tracing), which its authors no longer develop. [Apollo Tracing](apollo_tracing.md) has an example.

## Limit report

`extensions::LimitReport` adds `extensions.limits` to the response: how much the request used of each limit of the schema, and which of them would have refused it. `LimitReport::always()` does so for each request, `LimitReport::on_request()` only for those that ask for it. [What a request uses](limits.md#what-a-request-uses) has an example.

## Logger

It writes the type and the name of each operation, and the `code` and the `path` of each error, to the crate [log](https://crates.io/crates/log), at the level `info` with the target `graphql-turbo`. A request that is refused has its errors there too.

There are no values of a client or a resolver in it, as those can be personal data. `Logger::with_options` takes the `TellOptions` that all of these extensions have in common: `with_document` writes the document with its arguments and variables, except for those that are marked [`secret`](define_input_object.md#redacting-sensitive-data), `with_variables` the variables as they were sent, and `with_error_messages` the text of an error. Think of who can read the log before you turn one on.

## OpenTelemetry
It makes the spans of a request, its steps and its resolvers for the crate [opentelemetry](https://crates.io/crates/opentelemetry). The [README of `graphql-turbo-extras`](https://github.com/scryer-media/graphql-turbo/tree/main/extras) shows how to set it up.

Its spans have no values of a client or a resolver, as those can be personal data. `with_options` takes `TellOptions`, of which `with_document`, `with_variables` and `with_error_messages` add them. If the span of a request does not record, because the request is not sampled, there are no other spans.

## Tracing
It is an extension that tells the subscriber of the [tracing crate](https://crates.io/crates/tracing) what a request does. It needs the feature `tracing`. All of it has the target `graphql_turbo::graphql`:

| Level | What |
|---|---|
| `INFO` | the spans `request` or `subscribe`, `parse`, `validation` and `execute` with the name of the `operation`, and an event `error` for each error with its `code` and `path` |
| `DEBUG` | a span `field` with its `path`, `parent_type` and `return_type` for each field that is not a scalar or an enum |

If no subscriber takes them, the extension costs nothing but that question, which is asked once for a request.

There are no values of a client or a resolver in them, as those can be personal data. These settings are off by default:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use graphql_turbo::extensions::{TellOptions, Tracing};

let options = TellOptions::new()
    // The document with its arguments and variables, as `source` of `parse`.
    .with_document(true)
    // The text of an error, as `error` of its event.
    .with_error_messages(true)
    // Spans for scalars and enums as well.
    .with_scalars(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing::with_options(options))
    .finish()
    .unwrap();
```
