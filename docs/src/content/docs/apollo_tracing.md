---
title: Apollo Tracing
---

Enable the `apollo_tracing` feature and register `ApolloTracing` to include resolver timings in `extensions.tracing`. The response follows the [Apollo Tracing format](https://github.com/apollographql/apollo-tracing).

The extension measures the first 10,000 resolvers started for each response. Every client receiving a traced response can see those timings. Enable it only where you intend to expose that information.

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
