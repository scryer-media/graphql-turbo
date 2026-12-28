---
title: DataLoader
---

A `DataLoader` groups concurrent lookups by key. Enable `dataloader` for the loader and `tokio` for the `TokioSpawner` and `TokioTimer` used below.

## The problem

Take a query for all todos, with the name of the user of each:

```graphql
{
  todos {
    user {
      name
    }
  }
}
```

The resolver of `name` knows one user, so it asks for one:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Database;
# impl Database {
#     async fn user_name(&self, id: u64) -> Result<String> { Ok(format!("user {id}")) }
#     async fn user_names(&self, ids: &[u64]) -> Result<Vec<(u64, String)>, Error> {
#         assert!(ids.len() <= 2);
#         Ok(ids.iter().rev().map(|id| (*id, format!("user {id}"))).collect())
#     }
# }
struct User {
    id: u64,
}

#[Object]
impl User {
    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        // SELECT name FROM users WHERE id = $1
        ctx.data::<Database>()?.user_name(self.id).await
    }
}
```

Fetching 100 todos takes one query for the list and 100 more for the names. This is the **N+1 problem**. Even two todos with the same user ID trigger separate lookups.

```sql
SELECT id, title, user_id FROM todos
SELECT name FROM users WHERE id = 1
SELECT name FROM users WHERE id = 2
SELECT name FROM users WHERE id = 1
-- and so on
```

## A loader

Implement `Loader` for something that loads many values at once. Its parameter is the type of the keys. In the resolver, `load_one` returns the value of one key:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# #[derive(Clone, Debug)]
# struct Unavailable;
# impl std::fmt::Display for Unavailable {
#     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("unavailable") }
# }
# use graphql_turbo::*;
# struct Database;
# impl Database {
#     async fn user_name(&self, id: u64) -> Result<String> { Ok(format!("user {id}")) }
#     async fn user_names(&self, ids: &[u64]) -> Result<Vec<(u64, String)>, Unavailable> {
#         assert!(ids.len() <= 2);
#         Ok(ids.iter().rev().map(|id| (*id, format!("user {id}"))).collect())
#     }
# }
use graphql_turbo::dataloader::{DataLoader, Loader, in_order};
use graphql_turbo::runtime::{TokioSpawner, TokioTimer};

struct UserNames {
    database: Database,
}

impl Loader<u64> for UserNames {
    type Value = String;
    type Error = Unavailable;

    async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, Unavailable> {
        // SELECT id, name FROM users WHERE id = ANY($1)
        let names: Vec<(u64, String)> = self.database.user_names(ids).await?;
        Ok(in_order(ids, names))
    }
}

struct User {
    id: u64,
}

#[Object]
impl User {
    async fn name(&self, ctx: &Context<'_>) -> Result<Option<String>> {
        Ok(ctx.data::<DataLoader<UserNames>>()?.load_one(self.id).await?)
    }
}

struct Query;

#[Object]
impl Query {
    async fn users(&self) -> Vec<User> {
        [1, 2, 1].map(|id| User { id }).into()
    }
}

# #[tokio::main]
# async fn main() {
let names = UserNames { database: Database };
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .data(DataLoader::new(names, TokioSpawner::current(), TokioTimer::default()))
    .finish()
    .unwrap();
# let response = schema.execute("{ users { name } }").await;
# assert_eq!(response.errors, []);
# assert_eq!(response.data, value!({ "users": [{ "name": "user 1" }, { "name": "user 2" }, { "name": "user 1" }] }));
# }
```

`load` gets each key once. It returns one value for each of them, in the order of the keys, and `None` for a key that has none. A database returns its rows in any order and leaves out those that do not exist, so `in_order` puts them where they belong. It also takes a map.

The error is `Clone`, as every resolver that waits for the batch gets it. Put one that is not into an `Arc`.

`DataLoader::new` also takes what spawns its tasks, and a timer. The feature `tokio` has `TokioSpawner` and `TokioTimer`, and `TokioSpawner::current` has to be called in a runtime. For another runtime, implement `runtime::Spawn` and `runtime::Timer`.

When the lookups fit in one batch, the database receives just two queries.

```sql
SELECT id, title, user_id FROM todos
SELECT id, name FROM users WHERE id = ANY('{1,2}')
```

For example, suppose user 2 has no database row. `in_order` restores the missing position, and the loader sends user 1's result to both callers.

| Stage | Values |
| --- | --- |
| Three calls to `load_one` | `1`, `2`, `1` |
| Distinct keys in one batch | `[1, 2]` |
| Database rows | `[(1, "user 1")]` |
| `in_order` | `[Some("user 1"), None]` |
| Results in caller order | `Some("user 1")`, `None`, `Some("user 1")` |

## When it loads

By default the executor collects keys while it polls ready resolvers. When the request yields, it dispatches the pending keys without a timer. Operations in an HTTP batch can share a loader and a batch.

A resolver that waits for other I/O first may miss that batch. Set a delay to collect keys across polls or requests. The timer starts with the first key. Reaching `max_batch_size` dispatches the batch early.

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::dataloader::*;
# use graphql_turbo::runtime::{TokioSpawner, TokioTimer};
# struct UserNames;
# impl Loader<u64> for UserNames {
#     type Value = String;
#     type Error = String;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, String> { Ok(vec![None; ids.len()]) }
# }
# #[tokio::main]
# async fn main() {
use std::time::Duration;

let loader = DataLoader::new(UserNames, TokioSpawner::current(), TokioTimer::default())
    .delay(Duration::from_millis(1));
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

A batch has at most 1,000 keys. `max_batch_size` changes that.

A request, or an HTTP batch, begins no further item of a list or field of an object while 16,384 fields and items wait and one of them is of that list or object. The representations of `_entities` are such a list, and a field that is resolved [for all items of a list at once](define_complex_object.md#resolve-a-field-for-many-objects-at-once) counts as one field. The items and fields after them are begun as some of these are done, so what they load is in later batches, also with a larger `max_batch_size`. The response is the same. [`limit_waiting`](limits.md#the-schema) of the schema builders changes the number.

Always `.await` the load. Blocking the executor thread with `block_on` can prevent the request from yielding, leaving the loader waiting indefinitely.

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

## A cache

`DataLoader::new` forgets a value as soon as all who asked for it have it. `DataLoader::with_cache` takes a cache as its last argument, and then asks for a key only if it does not have it:

- `HashMapCache` holds up to 10,000 values of each type of key, or as many as `max_entries` says.
- `LruCache` holds as many as you say, and forgets the one first that was not used for the longest time.

Neither forgets a value because of its age. `feed_one` and `feed_many` put a new value there, and `clear_one` and `clear` remove what is out of date. A loader in the data of the schema is shared by all requests, so its cache must not hold what only one user may see. For a cache that ends with the request, make the loader for each request and put it into the data of the request.

## Load the values of a whole list

`load_one` is called for every item. A [batch resolver](define_complex_object.md#resolve-a-field-for-many-objects-at-once) gets all the items of a list, and `load_each` loads one value for each of them, in the order of the items:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# use graphql_turbo::dataloader::*;
# use graphql_turbo::runtime::{TokioSpawner, TokioTimer};
# struct UserNames;
# impl Loader<u64> for UserNames {
#     type Value = String;
#     type Error = String;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, String> {
#         Ok(ids.iter().map(|id| Some(format!("user {id}"))).collect())
#     }
# }
#[derive(SimpleObject)]
#[graphql(complex)]
struct Todo {
    title: String,
    #[graphql(skip)]
    user_id: Option<u64>,
}

#[ComplexObject]
impl Todo {
    #[graphql(batch)]
    async fn user_name(todos: &[&Self], ctx: &Context<'_>) -> Result<Vec<Option<String>>> {
        let names = ctx.data::<DataLoader<UserNames>>()?;
        Ok(names.load_each(todos.iter().map(|todo| todo.user_id)).await?)
    }
}
# struct Query;
# #[Object]
# impl Query {
#     async fn todos(&self) -> Vec<Todo> {
#         [Some(2), None].map(|user_id| Todo { title: "Read".into(), user_id }).into()
#     }
# }
# #[tokio::main]
# async fn main() {
#     let names = DataLoader::new(UserNames, TokioSpawner::current(), TokioTimer::default());
#     let schema = Schema::build(Query, EmptyMutation, EmptySubscription).data(names).finish().unwrap();
#     let response = schema.execute("{ todos { title userName } }").await;
#     assert_eq!(response.errors, []);
#     assert_eq!(response.data, value!({ "todos": [{ "title": "Read", "userName": "user 2" }, { "title": "Read", "userName": null }] }));
# }
```

## Several types of keys

One type can be the loader for several types of keys, each with its own values:

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::dataloader::*;
# use graphql_turbo::runtime::{TokioSpawner, TokioTimer};
# #[derive(Clone, Debug, PartialEq)]
# struct User { id: u64 }
# #[derive(Clone, Debug, PartialEq)]
# struct Todo { id: u64 }
#[derive(Clone, PartialEq, Eq, Hash)]
struct UserId(u64);

#[derive(Clone, PartialEq, Eq, Hash)]
struct TodoId(u64);

struct Tables;

impl Loader<UserId> for Tables {
    type Value = User;
    type Error = String;

    async fn load(&self, ids: &[UserId]) -> Result<Vec<Option<User>>, String> {
        Ok(ids.iter().map(|id| Some(User { id: id.0 })).collect())
    }
}

impl Loader<TodoId> for Tables {
    type Value = Todo;
    type Error = String;

    async fn load(&self, ids: &[TodoId]) -> Result<Vec<Option<Todo>>, String> {
        Ok(ids.iter().map(|id| Some(Todo { id: id.0 })).collect())
    }
}

# #[tokio::main]
# async fn main() {
let tables = DataLoader::new(Tables, TokioSpawner::current(), TokioTimer::default());
assert_eq!(tables.load_one(UserId(1)).await, Ok(Some(User { id: 1 })));
assert_eq!(tables.load_one(TodoId(1)).await, Ok(Some(Todo { id: 1 })));
# }
```
