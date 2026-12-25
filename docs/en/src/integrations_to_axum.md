# Axum

## Request example

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## Subscription example

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use graphql_turbo_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```
