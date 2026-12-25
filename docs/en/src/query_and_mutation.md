# Query and Mutation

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
