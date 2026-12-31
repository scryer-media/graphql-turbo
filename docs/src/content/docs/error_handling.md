---
title: Error handling
---

Return `Result<T>` when a resolver can fail. This is shorthand for `std::result::Result<T, graphql_turbo::Error>`. You can also specify your own error type as `Result<T, E>`.

`?` converts errors that implement `Display + Send + Sync + 'static` into an `Error` with the same message. Use a public message if the original error contains internal details.

When a resolver fails, GraphQL records the error path and replaces the nearest nullable value with `null`. If every field on the path is non-null, the entire `data` value becomes `null`.

<figure class="diagram">
<figcaption>If user.name fails and user is nullable</figcaption>
<div class="pair">
<div><b>name: String</b>Only the field becomes null.<br><samp>{"user":{"name":null}}</samp></div>
<div><b>name: String!</b>The error propagates to the user.<br><samp>{"user":null}</samp></div>
</div>
</figure>

Both examples show `data` only. In both responses, `errors[0].path` is `["user", "name"]`. The same rule applies to [lists and their items](typesystem.md).

This resolver adds a code to the error. [Error extensions](error_extensions.md) has more about it.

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

## Errors for other code

`Error` does not implement `std::error::Error`, because everything that implements `Display` becomes one with `?`. `into_std()` gives a `StdError`, which does implement it, for a function that returns `Box<dyn std::error::Error + Send + Sync>` or the error type of another crate. The code, the extensions and the source are kept, and `?` in a resolver makes it the same `Error` again.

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

`source()` is there if the source is known to be a standard error, as it is with `Error::from_std` and for a boxed one. For an error that came from `?`, name its type: `err.into_std().with_source_as::<std::io::Error>()`.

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
