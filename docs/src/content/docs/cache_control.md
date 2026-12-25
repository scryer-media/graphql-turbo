---
title: Cache control
---

Production environments often rely on caching to improve performance.

A GraphQL query will call multiple resolver functions and each resolver can have a different cache definition. Some may cache for a few seconds, some may cache for a few hours, some may be the same for all users, and some may be different for each session.

`Async-graphql` provides a mechanism that allows you to define the cache time and scope for each resolver.

You can define cache parameters on the object or on its fields. The following example shows two uses of cache control parameters.

You can use `max_age` parameters to control the age of the cache (in seconds), and you can also use `public` and `private` to control the scope of the cache. When you do not specify it, the scope will default to `public`.

when querying multiple resolvers, the results of all cache control parameters will be combined and the `max_age` minimum value will be taken. If the scope of any object or field is `private`, the result will be `private`.

We can use `QueryResponse` to get a merged cache control result from a query result, and call `CacheControl::value` to get the corresponding HTTP header.

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
#[Object(cache_control(max_age = 60))]
impl Query {
    #[graphql(cache_control(max_age = 30))]
    async fn value1(&self) -> i32 {
        1
    }

    #[graphql(cache_control(private))]
    async fn value2(&self) -> i32 {
        2
    }

    async fn value3(&self) -> i32 {
        3
    }
}
```

The following are different queries corresponding to different cache control results:

```graphql
# max_age=30
{ value1 }
```

```graphql
# max_age=30, private
{ value1 value2 }
```

```graphql
# max_age=60
{ value3 }
```

## Fields that need a max age

A response must not be cached because of what somebody forgot. If anything in the schema says how long it may be cached, a field needs a max age:

- if it has an object, an interface or a union: its own, or that of the object;
- if it is a field of a root object and has a scalar or an enum: its own, or that of the root object.

If one of them has none, the header is `no-store`. All other scalars are cached as the object they are in. The field `_entities` of a subgraph has the max age of the entities that are asked for.

`SchemaBuilder::default_max_age` sets the seconds for fields that need a max age and have none:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .default_max_age(30)
    .finish().unwrap();
```

There is no header if nothing in the schema says anything about caches. A response with errors has `no-store`.

## Requests for what has changed

With `RequestOptions::conditional_get`, the response to a `GET` request has an `ETag`. A client that sends it back in `If-None-Match` gets the status `304 Not Modified` and no body if the response would be the same. This needs the feature `persisted-queries`, and is off by default:

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::RequestOptions;

let options = RequestOptions::default().conditional_get(true);
```

In axum they are set with `GraphQL::options` or the layer `GraphQLOptions`, and in actix-web with `app_data`. With this option:

- a response with errors, or with a field that is not to be stored, has `no-store` and no `ETag`;
- a response has `private` if the request has the header `Authorization` or `Cookie`, whatever the fields say. `RequestOptions::also_credential_headers` adds other headers to these two, and `only_credential_headers` replaces them;
- a response has `no-cache` if nothing in the schema says anything about caches, so a client can keep it, and asks each time;
- `Vary` has `accept` and the headers above. If anything else in a request changes the answer, such as another header that `request_data` or a resolver reads, name it in `also_credential_headers`, or a cache in front of the server gives one client the answer of another.

The hash has a random seed, which is another one each time the server starts. Then a client gets the whole response again, once. Several servers behind one cache or load balancer have to have the same seed, or a tag of one means nothing to the others: `RequestOptions::etag_seed` sets a number that you choose at random and do not publish.

The server keeps no responses. It runs the query for each request, and the tag is a hash of what comes out, so this saves the transfer and not the work. A resolver that knows a version of its data can set the tag, and then nothing is hashed:

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
struct Query;

#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn news(&self, ctx: &Context<'_>) -> i32 {
        ctx.insert_http_header("etag", "\"version-5\"");
        1
    }
}
```

The tag of a resolver stands for the whole response, so this is for schemas whose clients ask for one such field at a time. The headers of a resolver take the place of those above, but a response stays `private` for a request that has one of these headers.
