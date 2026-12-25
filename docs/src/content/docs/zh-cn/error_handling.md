---
title: 错误处理
---

可能失败的 Resolver 返回 `Result`。本库的 `Result` 是 `std::result::Result<T, E>`，如果没有指定 `E`，它就是 `graphql_turbo::Error`。

任何实现了 `Display`，并且是 `Send`、`Sync` 和 `'static` 的错误，`?` 都会把它变成消息相同的 `Error`。失败的字段如果可以为空，就是 `null`，否则它所在的对象为 `null`。

下面的 Resolver 为错误加上错误码。更多内容见[错误扩展](error_extensions.md)。

```rust
# extern crate graphql_turbo;
# use std::num::ParseIntError;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn parse_with_extensions(&self, input: String) -> Result<i32> {
        Ok(input
            .parse()
            .map_err(|err: ParseIntError| err.extend_with(|_, e| e.set("code", 400)))?)
    }
}
```

## 订阅中的错误

流中的各项也可以是 `Result`，例如 `impl Stream<Item = Result<MyItem, MyError>>`。这时你自己的错误类型必须是 `Clone`。错误对流有什么影响，见[订阅](subscription.md#错误)。

## 库的错误

由库本身产生的错误带有 `ErrorCode`，作为 `extensions.code` 发送，例如 `GRAPHQL_VALIDATION_FAILED` 或 `QUERY_TOO_DEEP`。关于限制的错误在扩展中还有 `limit`，以及已知时的 `actual`。Resolver 的错误只有在 Resolver 设置了错误码时才有，用 `Error::coded` 或扩展中的 `code` 设置。全部错误码见[错误码](error_codes.md)。

`sent_code()` 返回将要发送的错误码，无论它来自哪里；`sent_extensions()` 返回包括它在内的所有扩展。

## 在发送之前修改错误

`SchemaBuilder::map_errors` 在每个错误发送之前看到它一次，并可以修改它。下面的例子隐藏 Resolver 透露的服务端内部信息：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> Result<i32> {
        Err(Error::new("cannot connect to 10.0.0.1"))
    }
}

let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .map_errors(|mut err| {
        if err.sent_code().is_none() {
            err.message = "Something went wrong.".to_string();
            err.code = Some(ErrorCode::InternalServerError);
        }
        err
    })
    .finish().unwrap();
```
