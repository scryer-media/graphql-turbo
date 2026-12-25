---
title: 查询缓存控制
---

生产环境下通常依赖缓存来提高性能。

一个 GraphQL 查询会调用多个 Resolver 函数，每个 Resolver 函数都能够具有不同的缓存定义。有的可能缓存几秒钟，有的可能缓存几个小时，有的可能所有用户都相同，有的可能每个会话都不同。

`Async-graphql`提供一种机制允许定义结果的缓存时间和作用域。

你可以在**对象**上定义缓存参数，也可以在**字段**上定义，下面的例子展示了缓存控制参数的两种用法。

你可以用`max_age`参数来控制缓存时长（单位是秒），也可以用`public`和`private`来控制缓存的作用域，当你不指定时，作用域默认是`public`。

`Async-graphql`查询时会合并所有缓存控制指令的结果，`max_age`取最小值。如果任何对象或者字段的作用域为`private`，则其结果的作用域为`private`，否则为`public`。

我们可以从查询结果`QueryResponse`中获取缓存控制合并结果，并且调用`CacheControl::value`来获取对应的 HTTP 头。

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

下面是不同的查询对应不同缓存控制结果：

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

## 需要缓存时间的字段

响应不应该因为有人忘记了什么而被缓存。只要模式中任何地方定义了响应可以缓存多久，下列字段就需要缓存时间：

- 返回对象、接口或联合类型的字段：使用字段自己的缓存时间，或者该对象的缓存时间；
- 根对象中返回标量或枚举的字段：使用字段自己的缓存时间，或者根对象的缓存时间。

如果其中某个字段没有缓存时间，HTTP 头为`no-store`。其它标量字段与所在的对象使用相同的缓存时间。子图的`_entities`字段使用所请求实体的缓存时间。

`SchemaBuilder::default_max_age`为需要缓存时间但没有定义的字段设置默认值（单位为秒）：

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

如果模式中没有任何缓存参数，就没有这个 HTTP 头。带有错误的响应是`no-store`。

## 条件请求

设置`RequestOptions::conditional_get`后，`GET`请求的响应带有`ETag`。客户端在`If-None-Match`中发回它，如果响应没有变化，就会得到没有正文的状态`304 Not Modified`。这需要特性`persisted-queries`，并且默认关闭：

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::RequestOptions;

let options = RequestOptions::default().conditional_get(true);
```

在 axum 中用`GraphQL::options`或`GraphQLOptions`层来设置，在 actix-web 中用`app_data`来设置。启用这个选项后：

- 带有错误的响应，或者包含不应保存的字段的响应，是`no-store`，没有`ETag`；
- 如果请求带有`Authorization`或`Cookie`，无论字段如何定义，响应都是`private`。`RequestOptions::also_credential_headers`在这两个之外再添加请求头，`only_credential_headers`则替换它们；
- 如果模式中没有任何缓存参数，响应为`no-cache`，因此客户端可以保存它，但每次都要询问；
- `Vary`包含`accept`和上述请求头。如果请求中的其它内容也会改变响应，例如`request_data`或 Resolver 读取的另一个请求头，也要用`also_credential_headers`写明，否则服务器前面的缓存会把一个客户端的响应交给另一个客户端。

哈希使用随机种子，服务器每次启动时都不同，此后客户端会重新获得一次完整的响应。位于同一个缓存或负载均衡器之后的多个服务器必须使用相同的种子，否则一个服务器的标签对其它服务器没有意义：请用`RequestOptions::etag_seed`设置一个随机选择且不公开的数字。

服务器不保存响应。每个请求都会执行查询，标签是所得结果的哈希，所以这节省的是传输，而不是计算。如果 Resolver 知道数据的版本，可以自己设置标签，这样就不会计算哈希：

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

Resolver 的标签代表整个响应，所以这适用于客户端每次只请求一个这样的字段的模式。Resolver 设置的 HTTP 头会取代上面的那些，但如果请求带有上述请求头之一，响应仍然是`private`。
