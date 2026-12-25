---
title: 缓存控制
---

`cache_control` 说明字段的值可以缓存多久，以及由谁缓存。响应采用其各字段中最严格的设置，集成把它作为 `Cache-Control` 头发送。

- `max_age` 是秒数，以响应中最小的为准。
- `private` 用于属于一个用户的值。只要有一个这样的字段，整个响应就是 `private`。没有它时，值是 `public`。
- `no_cache` 用于缓存每次都必须重新询问的值。

它可以写在对象上，适用于对象的所有字段，也可以写在字段上。在程序中，`Response::cache_control` 是结果，`CacheControl::value` 是该头的文本。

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

| 查询 | 头 |
| --- | --- |
| `{ value1 }` | `max-age=30` |
| `{ value1 value2 }` | `max-age=30, private` |
| `{ value3 }` | `max-age=60` |

## 需要缓存时间的字段

响应不应该因为有人忘记了什么而被缓存。只要模式中有任何地方说明响应可以缓存多久，下列字段就需要缓存时间：

- 返回对象、接口或联合的字段：字段自己的缓存时间，或者该对象的缓存时间；
- 根对象中返回标量或枚举的字段：字段自己的缓存时间，或者根对象的缓存时间。

如果其中某个字段没有缓存时间，该头是 `no-store`。其他标量与所在的对象缓存时间相同。子图的 `_entities` 字段使用所请求实体的缓存时间。

`SchemaBuilder::default_max_age` 为需要缓存时间但没有设置的字段设置秒数：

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

如果模式中没有任何关于缓存的内容，就没有这个头。带有错误的响应是 `no-store`。

## 条件请求

设置 `RequestOptions::conditional_get` 后，`GET` 请求的响应带有 `ETag`。客户端在 `If-None-Match` 中发回它，如果响应仍然相同，就会得到状态 `304 Not Modified`，没有正文。这需要特性 `persisted-queries`，默认关闭：

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::RequestOptions;

let options = RequestOptions::default().conditional_get(true);
```

在 axum 中用 `GraphQL::options` 或 `GraphQLOptions` 层设置，在 actix-web 中用 `app_data` 设置。启用这个选项后：

- 带有错误的响应，或者包含不应保存的字段的响应，是 `no-store`，没有 `ETag`；
- 如果请求带有 `Authorization` 或 `Cookie` 头，无论字段如何设置，响应都是 `private`。`RequestOptions::also_credential_headers` 在这两个之外再添加其他头，`only_credential_headers` 则替换它们；
- 如果模式中没有任何关于缓存的内容，响应是 `no-cache`，因此客户端可以保存它，但每次都要询问；
- `Vary` 包含 `accept` 和上述头。如果请求中的其他内容也会改变响应，例如 `request_data` 或 Resolver 读取的另一个头，也要在 `also_credential_headers` 中写明，否则服务端前面的缓存会把一个客户端的响应交给另一个客户端。

哈希使用随机种子，服务端每次启动时都不同，此后客户端会重新获得一次完整的响应。位于同一个缓存或负载均衡器之后的多个服务端必须使用相同的种子，否则一个服务端的标签对其他服务端没有意义：`RequestOptions::etag_seed` 设置一个由你随机选择且不公开的数字。

服务端不保存响应。它为每个请求执行查询，标签是所得结果的哈希，所以这节省的是传输，而不是计算。如果 Resolver 知道数据的版本，可以自己设置标签，这样就不会计算哈希：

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

Resolver 的标签代表整个响应，所以这适用于客户端每次只请求一个这样的字段的模式。Resolver 设置的头会代替上面的那些，但如果请求带有上述头之一，响应仍然是 `private`。
