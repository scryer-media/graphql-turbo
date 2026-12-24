# Axum

## Request example

```rust
# extern crate async_graphql_axum;
# extern crate async_graphql;
# extern crate axum;
# use async_graphql::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use async_graphql_axum::GraphQL;
use axum::Router;

let app: Router = Router::new()
    .route_service("/", GraphQL::new(schema));
```

## Subscription example

```rust
# extern crate async_graphql_axum;
# extern crate async_graphql;
# extern crate axum;
# use async_graphql::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish();
use async_graphql_axum::GraphQLSubscription;
use axum::Router;

let app: Router = Router::new()
    .route_service("/ws", GraphQLSubscription::new(schema));
```
