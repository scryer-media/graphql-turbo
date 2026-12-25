---
title: Optimizing N+1 queries
---

Have you noticed some GraphQL queries end can make hundreds of database queries, often with mostly repeated data? Lets take a look why and how to fix it.

## Query Resolution

Imagine if you have a simple query like this:

```graphql
query {
  todos {
    users {
      name
    }
  }
}
```

and `User` resolver is like this:

```rust,ignore
struct User {
    id: u64,
}

#[Object]
impl User {
    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        let pool = ctx.data_unchecked::<Pool<Postgres>>();
        let (name,): (String,) = sqlx::query_as("SELECT name FROM user WHERE id = $1")
            .bind(self.id)
            .fetch_one(pool)
            .await?;
        Ok(name)
    }
}
```

The query executor will call the `Todos` resolver which does a `select * from todo and return N todos`. Then for each
of the todos, concurrently, call the `User` resolver, `SELECT from USER where id = todo.user_id`.

eg：

```sql
SELECT id, todo, user_id FROM todo
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
SELECT name FROM user WHERE id = $1
```

After executing `SELECT name FROM user WHERE id = $1` many times, and most `Todo` objects belong to the same user, we
need to optimize these codes!

## Dataloader

We need to group queries and exclude duplicate queries. `Dataloader` can do this.
[facebook](https://github.com/facebook/dataloader) gives a request-scope batch and caching solution.

The following is a simplified example of using `DataLoader` to optimize queries. 

```rust,ignore
use graphql_turbo::*;
use graphql_turbo::dataloader::*;
use std::sync::Arc;

struct UserNameLoader {
    pool: sqlx::PgPool,
}

impl Loader<u64> for UserNameLoader {
    type Value = String;
    type Error = Arc<sqlx::Error>;

    async fn load(&self, keys: &[u64]) -> Result<Vec<Option<String>>, Self::Error> {
        let names: Vec<(u64, String)> = sqlx::query_as("SELECT id, name FROM user WHERE id = ANY($1)")
            .bind(keys)
            .fetch_all(&self.pool)
            .await
            .map_err(Arc::new)?;
        Ok(in_order(keys, names))
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct User {
    id: u64,
}

#[ComplexObject]
impl User {
    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        let loader = ctx.data_unchecked::<DataLoader<UserNameLoader>>();
        let name: Option<String> = loader.load_one(self.id).await?;
        name.ok_or_else(|| "Not found".into())
    }
}
```

`load` returns one value for each key, in the order of the keys, and `None` for a key that has none. A database returns its rows in any order and leaves out those that do not exist, so `in_order` puts them where they belong. It also takes a map.

To expose `UserNameLoader` in the `ctx`, you have to register it with the schema. `DataLoader::new` takes the loader, what spawns its tasks, and a timer. The feature `tokio` provides `TokioSpawner` and `TokioTimer`, in `graphql_turbo::runtime`; for another runtime, implement `futures_util::task::Spawn` and `runtime::Timer`:

```rust,ignore
let schema = Schema::build(QueryRoot, EmptyMutation, EmptySubscription)
    .data(DataLoader::new(
        UserNameLoader,
        TokioSpawner::current(),
        TokioTimer::default(),
    ))
    .finish().unwrap();
```

In the end, only two SQLs are needed to query the results we want!

```sql
SELECT id, todo, user_id FROM todo
SELECT name FROM user WHERE id IN (1, 2, 3, 4)
```

## When it loads

The executor calls the resolvers of all fields that are there before it waits. Then the keys that these have asked for are loaded at once: each level of a query is one batch, and no time passes for it. The requests of a batch request share their batches as well.

A resolver that waits for something else before it asks the loader is too late for that batch. Its key is in the next one, with those of all resolvers that go on at the same moment, which is loaded as soon as the request waits again. To collect such keys, or those of several requests, set a delay. Each batch then waits that long after its first key:

```rust,ignore
DataLoader::new(UserNameLoader, TokioSpawner::current(), TokioTimer::default())
    .delay(Duration::from_millis(1))
```

A resolver must not block its thread until the loader answers, as with a `block_on` in it. The poll of the request then never ends, and nothing is loaded. With a delay and a runtime of several threads it still works.

What is asked for outside of a request, as in a task of its own, waits for a millisecond if no delay is set, and for no time after `without_delay()`.

## Errors

A load fails with a `LoadError`. It is `LoadError::Loader` with the error that the `Loader` returned, or `LoadError::NotLoaded` if the load ended without a result, because the runtime dropped its task, the loader panicked, or it did not return one value for each key. In a resolver, `?` turns either into a GraphQL error. To look at the error of the loader, match on it:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# use graphql_turbo::dataloader::*;
# struct UserNameLoader;
# impl Loader<u64> for UserNameLoader {
#     type Value = String;
#     type Error = String;
#     async fn load(&self, _: &[u64]) -> Result<Vec<Option<String>>, String> { todo!() }
# }
async fn name(loader: &DataLoader<UserNameLoader>, id: u64) -> Result<Option<String>> {
    match loader.load_one(id).await {
        Ok(name) => Ok(name),
        Err(LoadError::Loader(err)) => Err(Error::new(err)),
        Err(LoadError::NotLoaded) => Err("Try again later".into()),
    }
}
```

## Load the values of a whole list

`load_one` still has to be called for every item. A [batch resolver](define_complex_object.md) gets all the items of a list, and `load_each` loads one value for each of them, in the order of the keys:

```rust,ignore
#[ComplexObject]
impl Todo {
    #[graphql(batch)]
    async fn user(todos: &[&Self], ctx: &Context<'_>) -> Result<Vec<Option<User>>> {
        let loader = ctx.data_unchecked::<DataLoader<UserLoader>>();
        Ok(loader.load_each(todos.iter().map(|todo| Some(todo.user_id))).await?)
    }
}
```

## Implement multiple data types

You can implement multiple data types for the same `Loader`, like this:

```rust,ignore
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct PostgresLoader {
    pool: sqlx::PgPool,
}

impl Loader<UserId> for PostgresLoader {
    type Value = User;
    type Error = Arc<sqlx::Error>;

    async fn load(&self, keys: &[UserId]) -> Result<Vec<Option<User>>, Self::Error> {
        // Load users from database
    }
}

impl Loader<TodoId> for PostgresLoader {
    type Value = Todo;
    type Error = Arc<sqlx::Error>;

    async fn load(&self, keys: &[TodoId]) -> Result<Vec<Option<Todo>>, Self::Error> {
        // Load todos from database
    }
}
```
