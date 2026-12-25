---
title: 合并对象
---

要把查询根对象拆到多个模块，请为每个模块定义独立的对象，再用 `MergedObject` 合并。为 `Query` 的两个 `impl` 块同时添加 `#[Object]` 会产生冲突。第一个示例演示这种编译错误。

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

下面的写法将 `UserQuery` 和 `MovieQuery` 分开定义。GraphQL 客户端仍然可以直接在 `Query` 上选择 `users` 和 `movies`。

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

每个部分都需要自己的名称，虽然这个名称不在模式中。两个部分同名是 `finish()` 的 `SchemaError`。

合并后的对象可以是另一个合并对象的一部分，也可以是联合的成员，但不能属于接口：它没有接口能够调用的方法。

## 合并订阅

`#[derive(MergedSubscription)]` 对订阅的各个部分做同样的事：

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
