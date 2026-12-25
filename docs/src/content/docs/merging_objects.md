---
title: Merging Objects
---

To split a query root across modules, give each module its own object and combine them with `MergedObject`. Applying `#[Object]` to two `impl` blocks for `Query` produces conflicting implementations. This first example deliberately fails to compile.

```rust,compile_fail
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[derive(SimpleObject)]
# struct User { a: i32 }
# #[derive(SimpleObject)]
# struct Movie { a: i32 }
#[Object]
impl Query {
    async fn users(&self) -> Vec<User> {
        todo!()
    }
}

#[Object]
impl Query {
    async fn movies(&self) -> Vec<Movie> {
        todo!()
    }
}
```

In the working version, Rust keeps `UserQuery` and `MovieQuery` separate. GraphQL clients still select `users` and `movies` directly on `Query`.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct User { a: i32 }
# #[derive(SimpleObject)]
# struct Movie { a: i32 }
#[derive(Default)]
struct UserQuery;

#[Object]
impl UserQuery {
    async fn users(&self) -> Vec<User> {
        todo!()
    }
}

#[derive(Default)]
struct MovieQuery;

#[Object]
impl MovieQuery {
    async fn movies(&self) -> Vec<Movie> {
        todo!()
    }
}

#[derive(MergedObject, Default)]
struct Query(UserQuery, MovieQuery);

let schema = Schema::new(
    Query::default(),
    EmptyMutation,
    EmptySubscription
).unwrap();
```

Each part needs a name of its own, though it is not in the schema. Two parts with one name are a `SchemaError` of `finish()`.

A merged object can be a part of another one, and a member of a union, but not of an interface: it has no methods that the interface could call.

## Merging Subscriptions

`#[derive(MergedSubscription)]` does the same for the parts of a subscription:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use futures_util::stream::{Stream};
# #[derive(Default,SimpleObject)]
# struct Query { a: i32 }
#[derive(Default)]
struct Subscription1;

#[Subscription]
impl Subscription1 {
    async fn events1(&self) -> impl Stream<Item = i32> {
        futures_util::stream::iter(0..10)
    }
}

#[derive(Default)]
struct Subscription2;

#[Subscription]
impl Subscription2 {
    async fn events2(&self) -> impl Stream<Item = i32> {
        futures_util::stream::iter(10..20)
    }
}

#[derive(MergedSubscription, Default)]
struct Subscription(Subscription1, Subscription2);

let schema = Schema::new(
    Query::default(),
    EmptyMutation,
    Subscription::default()
).unwrap();
```
