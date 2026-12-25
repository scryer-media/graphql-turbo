---
title: 优化查询（解决 N+1 问题）
---

您是否注意到某些 GraphQL 查询需要执行数百个数据库查询，这些查询通常包含重复的数据，让我们来看看为什么以及如何修复它。

## 查询解析

想象一下，如果您有一个简单的查询，例如：

```graphql
query { todos { users { name } } }
```

实现`User`的 resolver 代码如下：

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

执行查询将调用`Todos`的 resolver，该 resolver 执行`SELECT * FROM todo`并返回 N 个`Todo`对象。然后对每个`Todo`对象同时调用`User`的
resolver 执行`SELECT name FROM user where id = $1`。

例如：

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

执行了多次`SELECT name FROM user WHERE id = $1`，并且，大多数`Todo`对象都属于同一个用户，我们需要优化这些代码！

## Dataloader

我们需要对查询分组，并且排除重复的查询。`Dataloader`就能完成这个工作，[facebook](https://github.com/facebook/dataloader) 给出了一个请求范围的批处理和缓存解决方案。

下面是使用`DataLoader`来优化查询请求的例子：

```rust,ignore
use graphql_turbo::*;
use graphql_turbo::dataloader::*;
use std::sync::Arc;

struct UserNameLoader {
    pool: sqlx::Pool<Postgres>,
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

struct User {
    id: u64,
}

#[Object]
impl User {
    async fn name(&self, ctx: &Context<'_>) -> Result<String> {
        let loader = ctx.data_unchecked::<DataLoader<UserNameLoader>>();
        let name: Option<String> = loader.load_one(self.id).await?;
        name.ok_or_else(|| "Not found".into())
    }
}
```

`load` 按键的顺序为每个键返回一个值，没有值的键返回 `None`。数据库返回的行顺序不定，并且不包含不存在的行，因此用 `in_order` 把它们放到对应的位置。它也接受映射。

要在 `ctx` 中获取 `UserNameLoader`，您必须将其注册到 `Schema` 中。`DataLoader::new` 的参数是加载器、任务生成器和定时器。`tokio` 特性在 `graphql_turbo::runtime` 中提供 `TokioSpawner` 和 `TokioTimer`；对于其它运行时，请实现 `futures_util::task::Spawn` 和 `runtime::Timer`：

```rust,ignore
let schema = Schema::build(QueryRoot, EmptyMutation, EmptySubscription)
    .data(DataLoader::new(
        UserNameLoader,
        TokioSpawner::current(),
        TokioTimer::default(),
    ))
    .finish().unwrap();
```

最终只需要两个查询语句，就查询出了我们想要的结果！

```sql
SELECT id, todo, user_id FROM todo
SELECT name FROM user WHERE id IN (1, 2, 3, 4)
```

## 何时加载

执行器在等待之前会调用所有已有字段的解析器，然后立即加载它们需要的键：查询的每一层是一个批次，并且不需要等待时间。同一个批量请求中的各个请求也共享批次。

如果解析器在使用加载器之前等待了其它内容，它就赶不上这个批次。它的键会与同一时刻继续执行的所有解析器的键一起进入下一个批次，并在请求再次等待时立即加载。如果需要收集这样的键，或者多个请求的键，可以设置延迟。每个批次会在收到第一个键之后等待这段时间：

```rust,ignore
DataLoader::new(UserNameLoader, TokioSpawner::current(), TokioTimer::default())
    .delay(Duration::from_millis(1))
```

Resolver 不能阻塞线程来等待加载器（例如在其中调用 `block_on`）：这样请求的轮询永远不会结束，也就不会加载任何内容。设置延迟并使用多线程运行时，仍然可以这样做。

在请求之外（例如单独的任务中）使用时，如果没有设置延迟，则等待一毫秒；使用 `without_delay()` 时不等待。

## 错误

加载失败时返回 `LoadError`：`LoadError::Loader` 包含 `Loader` 返回的错误；如果运行时丢弃了任务、加载器发生 panic，或者返回的值的数量与键的数量不同，则为 `LoadError::NotLoaded`。在 Resolver 中可以直接使用 `?`。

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

## 加载整个列表的值

`load_one` 仍然要为每一项调用一次。[批量解析器](define_complex_object.md)会得到列表的所有项，`load_each` 按键的顺序为每一项加载一个值：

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

## 同一个 Loader 支持多种数据类型

你可以为同一个`Loader`实现多种数据类型，就像下面这样：

```rust,ignore
struct PostgresLoader {
    pool: sqlx::Pool<Postgres>,
}

impl Loader<UserId> for PostgresLoader {
    type Value = User;
    type Error = Arc<sqlx::Error>;

    async fn load(&self, keys: &[UserId]) -> Result<Vec<Option<User>>, Self::Error> {
        // 从数据库中加载 User
    }
}

impl Loader<TodoId> for PostgresLoader {
    type Value = Todo;
    type Error = Arc<sqlx::Error>;

    async fn load(&self, keys: &[TodoId]) -> Result<Vec<Option<Todo>>, Self::Error> {
        // 从数据库中加载 Todo
    }
}
```
