---
title: Error handling
---

A resolver that can fail returns a `Result`. That of this library is `std::result::Result<T, E>` with `graphql_turbo::Error` for `E`, if you name no other.

`?` turns any error that implements `Display` and is `Send`, `Sync` and `'static` into an `Error` with the same message. A field that fails is `null` if it may be, and otherwise the object it is in is.

This resolver adds a code to the error. [Error extensions](error_extensions.md) has more about it.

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

## Errors in subscriptions

The items of a stream can be a `Result` too, as in `impl Stream<Item = Result<MyItem, MyError>>`. An error type of your own has to be `Clone` there. [Subscriptions](subscription.md#errors) says what an error does to the stream.

## Errors of the library

An error that the library itself makes has an `ErrorCode`, which is sent as `extensions.code`, for example `GRAPHQL_VALIDATION_FAILED` or `QUERY_TOO_DEEP`. An error about a limit also has the `limit` in its extensions and, where it is known, the `actual` value. An error of a resolver has a code only if the resolver sets one, with `Error::coded` or with a `code` in its extensions. [Error codes](error_codes.md) has all of them.

`sent_code()` returns the code that is sent, wherever it comes from, and `sent_extensions()` all extensions with it.

## Change errors before they are sent

`SchemaBuilder::map_errors` sees each error once before it is sent, and can change it. This one hides what a resolver says about the insides of the server:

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
