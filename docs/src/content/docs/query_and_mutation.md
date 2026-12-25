---
title: Query and Mutation
---

## Query root object

The query root object is a GraphQL object with a definition similar to other objects. Resolver functions for all fields of the query object are executed concurrently.

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct User { a: i32 }

struct Query;

#[Object]
impl Query {
    async fn user(&self, username: String) -> Result<Option<User>> {
        // Look up users from the database
#        todo!()
    }
}

```

## Mutation root object

The mutation root object is also a GraphQL object, but it executes sequentially. One mutation following from another will only be executed only after the first mutation is completed.

The following mutation root object provides an example of user registration and login:

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Mutation;

#[Object]
impl Mutation {
    async fn signup(&self, username: String, password: String) -> Result<bool> {
        // User signup
#        todo!()
    }

    async fn login(&self, username: String, password: String) -> Result<String> {
        // User login (generate token)
#        todo!()
    }
}
```

## Streams of futures that borrow

A resolver may borrow from `&self` and its arguments, and hold what it borrowed across an `.await`: a `Vec<&str>`, or a closure that captures one. The Rust compiler has a limit at one form of this, with the error ``implementation of `FnOnce` is not general enough``: `map` on a stream whose items are borrowed, with `buffered` or `buffer_unordered` after it. It is the same in any `async fn` whose future has to be `Send`, as that of a resolver has.

```rust,ignore
let names = stream::iter(&self.ids).map(|id| async move { fetch(id).await }).buffered(4);
```

Make the futures first, so that the closure is not a part of the stream:

```rust
# extern crate graphql_turbo;
# extern crate futures_util;
# extern crate tokio;
use futures_util::stream::{self, StreamExt};
use graphql_turbo::*;

# async fn fetch(id: &str) -> String { format!("name of {id}") }
struct Query { ids: Vec<String> }

#[Object]
impl Query {
    async fn names(&self) -> Vec<String> {
        let calls: Vec<_> = self.ids.iter().map(|id| async move { fetch(id).await }).collect();
        // Four at a time, in the order of the ids.
        stream::iter(calls).buffered(4).collect().await
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query { ids: vec!["a".into()] }, EmptyMutation, EmptySubscription).unwrap();
# let response = schema.execute("{ names }").await.into_result().unwrap();
# assert_eq!(response.data, value!({ "names": ["name of a"] }));
# }
```

`join_all`, `for_each_concurrent` and `then` of `futures_util`, and a `for` loop, have no such limit. A stream of values that are not borrowed, such as `stream::iter(self.ids.clone())` or `stream::iter(0..self.ids.len())`, has none either.

## File uploads

A mutation takes a file as an argument of the type `Upload`, or several as `Vec<Upload>`. This needs the feature `multipart`, which keeps the files in memory, or `tempfile`, which keeps the files of a request in a temporary file.

```rust
# extern crate graphql_turbo;
# extern crate futures_util;
use futures_util::AsyncReadExt;
use graphql_turbo::*;

struct Mutation;

#[Object]
impl Mutation {
    async fn count_bytes(&self, ctx: &Context<'_>, file: Upload) -> Result<u64> {
        let upload = file.value(ctx)?;
        println!("{} has {} bytes", upload.filename, upload.size());

        let mut reader = upload.into_async_read();
        let mut buffer = vec![0; 64 * 1024];
        let mut bytes = 0;
        loop {
            match reader.read(&mut buffer).await? {
                0 => return Ok(bytes),
                read => bytes += read as u64,
            }
        }
    }
}
```

Clients send the files as the [GraphQL multipart request specification](https://github.com/jaydenseric/graphql-multipart-request-spec) says:

```shell
curl localhost:8000 \
  --header 'x-graphql-turbo-preflight: 1' \
  --form 'operations={ "query": "mutation ($file: Upload!) { countBytes(file: $file) }", "variables": { "file": null } }' \
  --form 'map={ "0": ["variables.file"] }' \
  --form '0=@file.txt'
```

The header shows that no other web page made the browser send this request: a page can send a multipart request to any server, but a header only after the browser asked that server. Without `x-graphql-turbo-preflight` or `apollo-require-preflight`, a multipart request is refused.

`http::MultipartOptions` has the limits of such a request. A file has at most 256 MiB and a request at most 64 files. Without the feature `tempfile`, files are kept in memory, and have at most 64 MiB together. `None` removes one of these limits. A request that passes a limit is refused, and one whose files the server cannot store has the status 500 and the code `UPLOAD_STORAGE_FAILED`. `MultipartOptions` is a part of `http::RequestOptions`, which the pages of [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) show how to set.

## Lints

What the macros generate compiles in a crate with `#![forbid(unsafe_code)]`, `#![forbid(clippy::all)]` or `#![forbid(missing_docs)]`. There are four lints of `clippy::pedantic` that a resolver may have to go against, since the library or the schema asks for its signature: `unused_async`, `unused_self`, `unnecessary_wraps` and `trivially_copy_pass_by_ref`. The macros allow them for resolvers, and a lint that is forbidden cannot be allowed. So use `deny` for `clippy::pedantic` or for these four, not `forbid`.
