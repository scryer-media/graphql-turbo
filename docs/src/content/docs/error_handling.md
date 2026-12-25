---
title: Error handling
---

Resolve can return a `Result`, which has the following definition:

```rust,ignore
type Result<T> = std::result::Result<T, Error>;
```

Any `Error` that implements `std::fmt::Display` can be converted to `Error` and you can extend the error message.

The following example shows how to parse an input string to an integer. When parsing fails, it will return an error and attach an error message.
See the [Error Extensions](error_extensions.md) section of this book for more details.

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

#### Errors in subscriptions

Errors can be returned from subscription resolvers as well, using a return type of the form:
```rust,ignore
async fn my_subscription_resolver(&self) -> impl Stream<Item = Result<MyItem, MyError>> { ... }
```

Note however that the `MyError` struct must have `Clone` implemented, due to the restrictions placed by the `Subscription` macro. One way to accomplish this is by creating a custom error type, with `#[derive(Clone)]`, as [seen here](https://github.com/async-graphql/async-graphql/issues/845#issuecomment-1090933464).

#### Errors of the library

An error that the library itself makes has an `ErrorCode`, which is sent as `extensions.code`, for example `GRAPHQL_VALIDATION_FAILED` or `QUERY_TOO_DEEP`. An error about a limit also has the `limit` in its extensions and, where it is known, the `actual` value. An error of a resolver has a code only if the resolver sets one, with `Error::coded` or with a `code` in its extensions. `sent_code()` returns the code that is sent, wherever it comes from, and `sent_extensions()` all extensions with it.

A response has at most 100 validation errors. The validation stops at the next one, and the last error then has the code `TOO_MANY_VALIDATION_ERRORS`. `SchemaBuilder::limit_validation_errors` changes the number.

The limits on recursion depth, directives, aliases, complexity and depth are checked before anything else. A request that exceeds one has only that error.

`SchemaBuilder::map_errors` sees each error once before it is sent, and can change it:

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
