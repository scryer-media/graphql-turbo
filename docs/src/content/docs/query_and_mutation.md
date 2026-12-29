---
title: Query and Mutation
---

If one field depends on a write from another, put both at the top level of a single mutation. The operation type determines how the server schedules those fields.

<figure class="diagram">
<figcaption>Execution order within one operation</figcaption>
<div class="pair">
<div><b>Query · independent fields</b><div class="schedule"><samp>user</samp><samp>posts</samp></div>Sibling fields can run concurrently.</div>
<div><b>Mutation · ordered root fields</b><div class="schedule serial"><samp>signup</samp><samp>login</samp></div>Finish the first root field before starting the next.</div>
</div>
</figure>

## Query root object

Define the query root like any other object. Keep its resolvers independent of the order in which the client lists the fields.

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

Only the top-level fields of a single mutation run serially. Nested fields can still run concurrently. Separate operations in an [HTTP batch](http_requests.md#batches) can also overlap. If two operations must run in order, wait for the first response before sending the second.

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

```rust,compile_fail
# extern crate graphql_turbo;
# extern crate futures_util;
# use futures_util::{StreamExt, stream};
# use graphql_turbo::*;
# async fn fetch(id: &str) -> String { format!("name of {id}") }
# struct Query { ids: Vec<String> }
# #[Object]
# impl Query {
#     async fn names(&self) -> Vec<String> {
let names = stream::iter(&self.ids).map(|id| async move { fetch(id).await }).buffered(4);
#         names.collect().await
#     }
# }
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

## Parts that come later

With the feature `incremental-delivery`, a client can have what is slow after the rest. `@defer` on a fragment leaves its fields for later, and `@stream` on a list its items after the first `initialCount`:

```graphql
query {
  book(id: 1) {
    title
    ... @defer(label: "reviews") {
      reviews { text }
    }
    chapters @stream(initialCount: 2) { title }
  }
}
```

Your resolvers do not change, and no attribute is needed. This is for schemas of Rust types and for [those made at run time](dynamic_schema.md) alike. The directives follow a draft of the specification, which can still change.

The integrations send the parts over HTTP to a client that [asks for them](http_requests.md). Apollo Client does so if you give it the handler for this draft:

```js
import { ApolloClient, HttpLink, InMemoryCache } from "@apollo/client";
import { GraphQL17Alpha9Handler } from "@apollo/client/incremental";

const client = new ApolloClient({
  cache: new InMemoryCache(),
  link: new HttpLink({ uri: "/graphql" }),
  incrementalHandler: new GraphQL17Alpha9Handler(),
});
```

For each entry with data, this handler goes through all parts that are not complete. With many of them the client is slow: about 39,000 fragments with `@defer` that are open at once took it 22 to 35 seconds of processor time. The items of a list with `@stream` do not cost this. So prefer `@stream` for a long list to `@defer` in each of its items, and keep the number of deferred fragments small.

What does not wait for anything is resolved without a pause, also in lists with `@stream`, so a request with very many of them keeps its thread until all that is ready is done. On a runtime with a single thread no other request is answered in that time: use several threads there, or lower the [limits](limits.md) for such requests.

In a program, `Request::accept_parts` and `Schema::execute_stream` give a response for each part, and `Response::delivery` says what is in it:

```rust
# extern crate graphql_turbo;
# extern crate futures_util;
# extern crate tokio;
use futures_util::StreamExt;
use graphql_turbo::{delivery::PartContent, *};

struct Query;

#[Object]
impl Query {
    async fn name(&self) -> &str {
        "Ada"
    }

    async fn works(&self) -> Vec<&str> {
        vec!["Notes", "Letters"]
    }
}

# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = "{ name ... @defer(label: \"works\") { works } }";
let request = Request::new(query).accept_parts();
let responses: Vec<_> = schema.execute_stream(request).collect().await;

assert_eq!(responses[0].data, value!({ "name": "Ada" }));
let first = responses[0].delivery().unwrap();
assert_eq!(first.pending[0].label.as_deref(), Some("works"));

let last = responses[1].delivery().unwrap();
let works = value!({ "works": ["Notes", "Letters"] });
assert_eq!(last.incremental[0].content, PartContent::data(works));
assert!(responses[0].has_next() && !responses[1].has_next());
# }
```

Without `accept_parts`, and with `Schema::execute`, the one response has all of the data.

- A part with an error in a field that cannot be null has no data. The rest of the response stays as it is. An error in a field that can be null comes with the part.
- A `label` is sent back as it was written. Each has to be a string in the document, not a variable, and be there once. [`limit_label_bytes`](limits.md) bounds its length.
- Neither directive can be at the root of a mutation, or run in a subscription. `if: false` turns one off.
- `@defer` does nothing for a field that the client also asks for outside of the fragment: it comes with the first response.
- The server can send at once what it was asked to leave for later. [Limits](limits.md#parts-that-come-later) says when it does.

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

The `null` in `operations` reserves a slot for the upload. The `map` entry connects multipart part `0` to `variables.file`, so `file.value(ctx)` reads `file.txt`.

By default, a multipart request needs a nonempty `x-graphql-turbo-preflight` or `apollo-require-preflight` header. See [HTTP request checks](http_requests.md#which-requests-are-accepted) for the configuration.

The package `apollo-upload-client` sends files this way for Apollo Client. Give its link the header: `new UploadHttpLink({ headers: { "apollo-require-preflight": "true" } })`. This link reads one response only, so do not use `@defer` in a mutation that goes through it.

`http::MultipartOptions` has the limits of such a request. A file has at most 256 MiB, a request at most 64 files, and all of them together at most 1 GiB. Without the feature `tempfile`, files are kept in memory, and have at most 64 MiB together. `None` removes one of these limits. [Limits](limits.md) has the others. A request that passes a limit is refused, and one whose files the server cannot store has the status 500 and the code `UPLOAD_STORAGE_FAILED`. `MultipartOptions` is a part of `http::RequestOptions`, which the pages of [axum](integrations_to_axum.md) and [actix-web](integrations_to_actix_web.md) show how to set.

## Lints

What the macros generate compiles in a crate with `#![forbid(unsafe_code)]` or `#![forbid(missing_docs)]`.
