---
title: Apollo Tracing
---

This extension measures how long each resolver takes, and puts that into the `extensions` of the response as `tracing`, in the [format of Apollo Tracing](https://github.com/apollographql/apollo-tracing). It needs the feature `apollo_tracing`.

A response has the first 10,000 resolvers that ran. The rest are not measured. Every client gets the numbers, so do not leave it on for the public.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
use graphql_turbo::extensions::ApolloTracing;

# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(ApolloTracing)
    .finish().unwrap();
```
