---
title: 错误处理
---

Resolver 函数可以返回一个 Result 类型，以下是 Result 的定义：

```rust,ignore
type Result<T> = std::result::Result<T, Error>;
```

任何错误都能够被转换为`Error`，并且你还能扩展标准的错误信息。

下面是一个例子，解析一个输入的字符串到整数，当解析失败时返回错误，并且附加额外的错误信息。

```rust
# extern crate graphql_turbo;
# use std::num::ParseIntError;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn parse_with_extensions(&self, input: String) -> Result<i32> {
        Ok("234a"
            .parse()
            .map_err(|err: ParseIntError| err.extend_with(|_, e| e.set("code", 400)))?)
    }
}
```

#### 库自身的错误

由库自身产生的错误带有 `ErrorCode`，以 `extensions.code` 发送，例如 `GRAPHQL_VALIDATION_FAILED` 或 `QUERY_TOO_DEEP`。与限制有关的错误还会在扩展中带有 `limit`，并在已知时带有 `actual` 值。解析函数的错误只有在它自己设置时才有代码：使用 `Error::coded`，或在扩展中设置 `code`。`sent_code()` 返回实际发送的代码，无论它来自哪里；`sent_extensions()` 返回包含它的全部扩展。

一个响应最多包含 100 个验证错误。再遇到一个时验证就会停止，这时最后一个错误的代码是 `TOO_MANY_VALIDATION_ERRORS`。可以用 `SchemaBuilder::limit_validation_errors` 更改这个数量。

递归深度、指令、别名、复杂度和深度的限制会最先检查。超出其中一项的请求只会得到这一个错误。

`SchemaBuilder::map_errors` 在每个错误发送之前调用一次，并且可以修改它：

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
