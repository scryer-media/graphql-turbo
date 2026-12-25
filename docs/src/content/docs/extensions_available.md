---
title: Extensions available
---

There are a lot of available extensions in the `graphql-turbo` to empower your GraphQL Server, some of these documentations are documented here.

## Analyzer
*Available in the repository*

The `analyzer` extension will output a field containing `complexity` and `depth` in the response extension field of each query.

## Apollo Tracing
*Available in the repository*

Apollo Tracing is an extension which includes analytics data for your queries. This extension works to follow the old and now deprecated [Apollo Tracing Spec](https://github.com/apollographql/apollo-tracing).

## Logger
*Available in the repository*

Logger is a simple extension allowing you to add some logging feature to `graphql-turbo`. It's also a good example to learn how to create your own extension. 

## OpenTelemetry
*Available in the `graphql-turbo-extras` crate*

OpenTelemetry is an extension providing an integration with the [opentelemetry crate](https://crates.io/crates/opentelemetry) to allow your application to capture distributed traces and metrics from `graphql-turbo`. 

This extension is available in the [`graphql-turbo-extras`](https://crates.io/crates/graphql-turbo-extras) crate. See the [extras crate README](https://github.com/scryer-media/graphql-turbo/tree/main/extras) for installation instructions and usage examples.

Its spans have no values of a client or a resolver, as those can be personal data. `with_document`, `with_variables` and `with_error_messages` add them. If the span of a request does not record, because the request is not sampled, there are no other spans.

## Tracing
*Available in the repository*

Tracing is an extension that tells the subscriber of the [tracing crate](https://crates.io/crates/tracing) what a request does. It needs the feature `tracing`. All of it has the target `graphql_turbo::graphql`:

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
use graphql_turbo::extensions::Tracing;

let tracing = Tracing::config()
    // The document with its arguments and variables, as `source` of `parse`.
    .with_document(true)
    // The text of an error, as `error` of its event.
    .with_error_messages(true)
    // Spans for scalars and enums as well.
    .with_trace_scalars(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(tracing)
    .finish()
    .unwrap();
```
