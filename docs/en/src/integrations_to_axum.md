# Axum

## Request example

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## Subscription example

Subscriptions over WebSockets need the `ws` feature:

```toml
[dependencies]
graphql-turbo-axum = { version = "8.0.0", features = ["ws"] }
```

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```
