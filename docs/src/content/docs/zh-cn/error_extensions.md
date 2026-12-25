---
title: 错误扩展
---

每个 GraphQL 错误都有 `message`。根据出错位置，错误还可能包含文档中的 `locations` 和响应中的 `path`。把供程序读取的详情放进 [`extensions`](https://spec.graphql.org/September2025/#sec-Errors.Extensions)，这样即使消息措辞改变，客户端也能根据稳定的错误码处理。

`Error::extend_with` 设置它们：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn page(&self) -> Result<i32> {
        Err(Error::new("The page is locked.").extend_with(|_, e| e.set("lockedBy", "ada")))
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ page }").await;
assert_eq!(
    to_value(&response).unwrap(),
    value!({
        "errors": [{
            "message": "The page is locked.",
            "locations": [{ "line": 1, "column": 3 }],
            "path": ["page"],
            "extensions": { "lockedBy": "ada" }
        }],
        "data": null
    })
);
# }
```

## 错误码

大多数客户端查看的是键 `code`。`Error::coded` 设置[库的错误码](error_codes.md)之一，`e.set("code", "PAGE_LOCKED")` 设置你自己的错误码。

## 其他 crate 的错误

`extend_with` 也可以用于任何实现了 `Display` 的错误的引用。消息是它的文本：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
use std::num::ParseIntError;

fn parse(text: &str) -> Result<i32> {
    text.parse()
        .map_err(|ref err: ParseIntError| err.extend_with(|_, e| e.set("code", "NOT_A_NUMBER")))
}

let err = parse("234a").unwrap_err();
assert_eq!(err.message, "invalid digit found in string");
assert_eq!(err.sent_code(), Some("NOT_A_NUMBER"));
```

闭包的第一个参数是该错误，可以从中取出需要的内容。每次调用都会添加扩展，已有的键会得到新的值。

## 自己的错误

如果某个类型的扩展总是相同，请为它实现 `ErrorExtensions`：

```rust
# extern crate graphql_turbo;
# extern crate thiserror;
# use graphql_turbo::*;
#[derive(Debug, thiserror::Error)]
pub enum MyError {
    #[error("Could not find resource")]
    NotFound,

    #[error("ServerError")]
    ServerError(String),
}

impl ErrorExtensions for MyError {
    fn extend(&self) -> Error {
        Error::new(self.to_string()).extend_with(|_, e| match self {
            MyError::NotFound => e.set("code", "NOT_FOUND"),
            MyError::ServerError(reason) => e.set("reason", reason.clone()),
        })
    }
}

fn find() -> std::result::Result<i32, MyError> {
    Err(MyError::NotFound)
}

struct Query;

#[Object]
impl Query {
    async fn plain(&self) -> Result<i32> {
        ResultExt::extend(find())
    }

    async fn more(&self) -> Result<i32> {
        find().extend_err(|_, e| e.set("id", 5))
    }
}
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# let error = schema.execute("{ more }").await.errors.remove(0);
# assert_eq!(error.sent_code(), Some("NOT_FOUND"));
# assert_eq!(error.message, "Could not find resource");
# let error = schema.execute("{ plain }").await.errors.remove(0);
# assert_eq!(error.sent_code(), Some("NOT_FOUND"));
# }
```

`ResultExt` 有 `extend` 和 `extend_err`，它们对 `Result` 做同样的事。其中的错误自身必须实现 `ErrorExtensions`，所以对其他 crate 的错误请像上面那样使用 `map_err`。

**单独使用 `?` 会丢失扩展。** 对每个实现了 `Display` 的类型，它只用文本创建 `Error`。请先调用 `extend` 或 `extend_err`。
