---
title: DataLoader
---

对列表的查询可能使服务端为每一项各询问一次数据库，而且经常是重复的内容。`DataLoader` 把它们收集起来，只询问一次。它需要特性 `dataloader`。

## 问题

以查询所有待办事项及其用户的名称为例：

```graphql
{
  todos {
    user {
      name
    }
  }
}
```

`name` 的 Resolver 只知道一个用户，所以只查询一个：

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

对于一百个待办事项，这意味着在第一次查询之后还有一百次查询，即使它们都属于同一个用户：

```sql
SELECT id, title, user_id FROM todos
SELECT name FROM users WHERE id = 1
SELECT name FROM users WHERE id = 2
SELECT name FROM users WHERE id = 1
-- and so on
```

## 加载器

为能够一次加载多个值的类型实现 `Loader`，它的参数是键的类型。在 Resolver 中，`load_one` 返回一个键的值：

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

`load` 得到的每个键只出现一次。它按键的顺序为每个键返回一个值，没有值的键返回 `None`。数据库以任意顺序返回各行，并且不包含不存在的行，因此用 `in_order` 把它们放到对应的位置。它也接受映射。

错误是 `Clone` 的，因为等待该批次的每个 Resolver 都会得到它。不是 `Clone` 的错误请放进 `Arc`。

`DataLoader::new` 还接受创建任务的对象和定时器。特性 `tokio` 提供 `TokioSpawner` 和 `TokioTimer`，`TokioSpawner::current` 必须在运行时中调用。对于其他运行时，请实现 `runtime::Spawn` 和 `runtime::Timer`。

现在无论列表多长，都只有两次查询：

```sql
SELECT id, title, user_id FROM todos
SELECT id, name FROM users WHERE id = ANY('{1,2}')
```

## 何时加载

执行器在等待之前会调用所有已有字段的 Resolver，然后立即加载它们请求的键：查询的每一层是一个批次，并且不需要等待时间。同一个批量请求中的各个请求也共享批次。

如果 Resolver 在询问加载器之前等待了其他内容，它就赶不上这个批次。它的键会与同一时刻继续执行的所有 Resolver 的键一起进入下一个批次，并在请求再次等待时立即加载。如果需要收集这样的键，或者多个请求的键，可以设置延迟。每个批次会在得到第一个键之后等待这段时间：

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

一个批次最多有 1,000 个键，可以用 `max_batch_size` 修改。

Resolver 不能阻塞线程来等待加载器（例如在其中调用 `block_on`）：这样请求的轮询永远不会结束，也就不会加载任何内容。设置延迟并使用多线程运行时，仍然可以这样做。

在请求之外（例如单独的任务中）请求的内容，如果没有设置延迟，则等待一毫秒；使用 `without_delay()` 后不等待。

## 错误

加载失败时返回 `LoadError`。`LoadError::Loader` 包含 `Loader` 返回的错误。如果加载没有结果就结束了，则为 `LoadError::NotLoaded`，原因可能是运行时丢弃了任务、加载器发生 panic，或者没有为每个键返回一个值。在 Resolver 中，`?` 会把两者变成 GraphQL 错误。要查看加载器的错误，请匹配它：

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

## 缓存

`DataLoader::new` 在所有请求者得到值之后立即忘记它。`DataLoader::with_cache` 的最后一个参数是缓存，此后只加载缓存中没有的键：

- `HashMapCache` 为每种类型的键最多保存 10,000 个值，或者 `max_entries` 指定的数量。
- `LruCache` 保存你指定的数量，并首先忘记最久没有使用的值。

两者都不会因为值的存在时间而忘记它。`feed_one` 和 `feed_many` 放入新的值，`clear_one` 和 `clear` 移除过期的值。模式数据中的加载器由所有请求共享，所以它的缓存不能包含只有一个用户可以看到的内容。如果需要随请求一起结束的缓存，请为每个请求创建加载器，并把它放进请求的数据。

## 加载整个列表的值

`load_one` 要为每一项调用一次。[批量 Resolver](define_complex_object.md#一次为多个对象解析一个字段) 会得到列表的所有项，`load_each` 按各项的顺序为每一项加载一个值：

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

## 多种类型的键

一个类型可以是多种类型的键的加载器，每种键有自己的值：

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
