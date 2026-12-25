---
title: Error extensions
---

An error in a response has a `message`, the `locations` in the query and the `path` of the field. Whatever else a client should know goes into the [`extensions`](https://spec.graphql.org/September2025/#sec-Errors.Extensions), a map with any keys. A program that reads the error should go by these, as the words of the message may change.

`Error::extend_with` sets them:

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

## Codes

The key `code` is what most clients look at. `Error::coded` sets one of [those of the library](error_codes.md), and `e.set("code", "PAGE_LOCKED")` one of your own.

## Errors of other crates

`extend_with` also works on a reference to any error that implements `Display`. The message is its text:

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

The first argument of the closure is the error, for what you want to take from it. Each call adds to the extensions, and a key that is there already gets the new value.

## Errors of your own

Implement `ErrorExtensions` for a type whose extensions are always the same:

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

`ResultExt` has `extend` and `extend_err`, which do the same for a `Result`. The error in it has to implement `ErrorExtensions` itself, so for one of another crate use `map_err` as above.

**A plain `?` loses the extensions.** It makes an `Error` of the text alone, for every type that implements `Display`. Call `extend` or `extend_err` first.
