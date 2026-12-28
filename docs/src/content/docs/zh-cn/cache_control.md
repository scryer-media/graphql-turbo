---
title: 缓存控制
---

`cache_control` 告诉 HTTP 缓存谁可以复用响应，以及可以复用多久。集成会将所选字段的策略合并为一个 `Cache-Control` 响应头。

- `max_age` 是秒数，以响应中最小的为准。
- `private` 用于属于一个用户的值。只要有一个这样的字段，整个响应就是 `private`。没有它时，值是 `public`。
- `no_cache` 允许存储，但复用前必须重新验证。

可以给整个对象设置策略，也可以单独设置字段。用 `Response::cache_control` 查看合并后的策略，用 `CacheControl::value()` 获取响应头文本。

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
# #[tokio::main]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# for (query, header) in [
#     ("{ value1 }", "max-age=30"),
#     ("{ value1 value2 }", "max-age=30, private"),
#     ("{ value3 }", "max-age=60"),
# ] {
#     let response = schema.execute(query).await.into_result().unwrap();
#     assert_eq!(response.cache_control.value().as_deref(), Some(header));
# }
# }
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

接口的字段使用实现该接口的所有对象中最严格的策略：对象自身的策略以及该字段的策略。接口或联合上的 `__typename` 也是如此。`... on Post` 中的选择只使用 `Post` 的策略。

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

如果模式中没有任何关于缓存的内容，就没有这个头。带有错误的响应是 `no-store`，无论解析函数设置了什么头。

## 条件请求

<figure class="diagram">
<figcaption>重新验证内容未变化的响应</figcaption>
<div class="endpoints"><span>客户端</span> <span>服务端</span></div>
<div class="wire"><span>客户端 · GET</span></div>
<div class="wire back"><span>服务端 · 200 + 正文 + ETag "v1"</span></div>
<div class="wire"><span>客户端 · GET · If-None-Match: "v1"</span></div>
<div class="wire back"><span>服务端 · 304 · 复用已存正文</span></div>
</figure>

`"v1"` 代表服务端生成的标签。如果响应有变化，服务端会发送新正文和新标签。要使用条件请求，请启用 `persisted-queries` 特性并设置 `RequestOptions::conditional_get`。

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

服务端仍会执行查询并计算结果的哈希。304 响应可以节省带宽。如果 Resolver 已经知道整个响应的版本，可以自行设置标签，跳过哈希计算。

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
