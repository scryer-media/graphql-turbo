---
title: 错误处理
---

Resolver 可能失败时，返回 `Result<T>`。它是 `std::result::Result<T, graphql_turbo::Error>` 的简写。也可以用 `Result<T, E>` 指定自己的错误类型。

`?` 将满足 `Display + Send + Sync + 'static` 的错误转换为消息相同的 `Error`。如果原始错误包含内部信息，请改用可以公开的消息。

解析失败时，GraphQL 会记录错误路径，并把路径上最近的可空值替换为 `null`。如果沿途所有字段都不可为空，整个 `data` 就会变成 `null`。

<figure class="diagram">
<figcaption>当 user.name 失败且 user 可为空时</figcaption>
<div class="pair">
<div><b>name: String</b>仅该字段变为空值。<br><samp>{"user":{"name":null}}</samp></div>
<div><b>name: String!</b>错误向上传播到 user。<br><samp>{"user":null}</samp></div>
</div>
</figure>

图中只展示 `data`。两种情况下，`errors[0].path` 都是 `["user", "name"]`。[列表和列表项](typesystem.md)也遵循这一规则。

下面的 Resolver 为错误加上错误码。更多内容见[错误扩展](error_extensions.md)。

```rust
# extern crate graphql_turbo;
use std::num::ParseIntError;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn parse_with_extensions(&self, input: String) -> Result<i32> {
        Ok(input
            .parse()
            .map_err(|err: ParseIntError| err.extend_with(|_, e| e.set("code", 400)))?)
    }
#     fn user(&self) -> Option<User> { Some(User) }
}
# struct User;
# #[Object]
# impl User {
#     fn optional(&self) -> Result<Option<String>> { Err(Error::new("Unavailable")) }
#     fn required(&self) -> Result<String> { Err(Error::new("Unavailable")) }
# }
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# for (query, data) in [
#     ("{ user { name: optional } }", value!({"user": {"name": null}})),
#     ("{ user { name: required } }", value!({"user": null})),
# ] {
#     let response = schema.execute(query).await;
#     assert_eq!(response.data, data);
#     assert_eq!(response.errors.len(), 1);
#     assert_eq!(response.errors[0].path(), &[
#         PathSegment::Field("user".into()), PathSegment::Field("name".into()),
#     ]);
# }
# }
```

## 用于其他代码的错误

`Error` 没有实现 `std::error::Error`，因为任何实现了 `Display` 的类型都会通过 `?` 变成 `Error`。`into_std()` 返回实现了该 trait 的 `StdError`，可用于返回 `Box<dyn std::error::Error + Send + Sync>` 或其他 crate 的错误类型的函数。错误码、扩展和来源都会保留，在 Resolver 中用 `?` 又会得到原来的 `Error`。

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, StdError};

fn load() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let err = Error::from_std(std::io::Error::other("no disk"));
    Err(err.with_extension("code", "NO_DISK").into_std())?
}

let err = load().unwrap_err();
assert_eq!(err.source().unwrap().to_string(), "no disk");
let err = err.downcast_ref::<StdError>().unwrap();
assert_eq!(err.error().sent_code(), Some("NO_DISK"));
```

只有已知来源是标准错误时才有 `source()`，例如使用 `Error::from_std` 或来源是装箱的错误。对于由 `?` 得到的错误，请指明其类型：`err.into_std().with_source_as::<std::io::Error>()`。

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
