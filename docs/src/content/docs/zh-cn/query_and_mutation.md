---
title: 查询和变更
---

如果一个字段依赖另一个字段的写入结果，请把它们放在同一个变更操作的顶层。操作类型决定了服务端如何安排这些字段的执行顺序。

<figure class="diagram">
<figcaption>同一操作中的执行顺序</figcaption>
<div class="pair">
<div><b>查询 · 独立字段</b><div class="schedule"><samp>user</samp><samp>posts</samp></div>同级字段可以并发执行。</div>
<div><b>变更 · 有序的根字段</b><div class="schedule serial"><samp>signup</samp><samp>login</samp></div>第一个根字段完成后才开始执行下一个。</div>
</div>
</figure>

## 查询根对象

查询根对象的定义方式与其他对象相同。Resolver 不应依赖客户端列出字段的顺序。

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

## 变更根对象

只有同一个变更操作的顶层字段会串行执行。嵌套字段仍然可以并发执行。[HTTP 批量请求](http_requests.md#批量请求)中的不同操作也可以并发执行。如果两个操作有先后依赖，请收到第一个响应后再发送第二个请求。

下面的变更根对象提供用户注册和登录操作：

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

## 由借用数据的 future 组成的流

Resolver 可以借用 `&self` 和参数中的数据，并在 `.await` 前后一直持有：例如 `Vec<&str>`，或捕获它的闭包。Rust 编译器对其中一种写法有限制，错误为 ``implementation of `FnOnce` is not general enough``：对元素为借用的流使用 `map`，之后再使用 `buffered` 或 `buffer_unordered`。任何 future 必须是 `Send` 的 `async fn` 都是如此，Resolver 的 future 也必须是 `Send`。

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

先创建这些 future，使闭包不成为流的一部分：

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

`futures_util` 的 `join_all`、`for_each_concurrent` 和 `then`，以及 `for` 循环，没有这个限制。元素不是借用的流也没有，例如 `stream::iter(self.ids.clone())` 或 `stream::iter(0..self.ids.len())`。

## 文件上传

Mutation 可以用 `Upload` 类型的参数接收一个文件，或者用 `Vec<Upload>` 接收多个文件。这需要启用 `multipart` 特性（文件保存在内存中），或者 `tempfile` 特性（一个请求的所有文件保存在一个临时文件中）。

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

客户端按照 [GraphQL multipart 请求规范](https://github.com/jaydenseric/graphql-multipart-request-spec)发送文件：

```shell
curl localhost:8000 \
  --header 'x-graphql-turbo-preflight: 1' \
  --form 'operations={ "query": "mutation ($file: Upload!) { countBytes(file: $file) }", "variables": { "file": null } }' \
  --form 'map={ "0": ["variables.file"] }' \
  --form '0=@file.txt'
```

`operations` 中的 `null` 为文件预留位置。`map` 将编号为 `0` 的部分对应到 `variables.file`，所以 `file.value(ctx)` 读取的是 `file.txt`。

默认情况下，multipart 请求需要非空的 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 请求头。配置见 [HTTP 请求检查](http_requests.md#接受哪些请求)。

`apollo-upload-client` 包以这种方式为 Apollo Client 发送文件。请为它的 link 设置这个请求头：`new UploadHttpLink({ headers: { "apollo-require-preflight": "true" } })`。这个 link 只能读取一个响应，因此不要在经过它的变更中使用 `@defer`。

`http::MultipartOptions` 用于设置这类请求的限制。默认情况下，单个文件最大 256 MiB，每个请求最多 64 个文件，所有文件合计最大 1 GiB。没有启用 `tempfile` 特性时，文件保存在内存中，总大小最大 64 MiB。设为 `None` 可以取消其中的限制。其他限制见[限制](limits.md)。超过限制的请求会被拒绝；服务器无法保存文件时，状态码为 500，代码为 `UPLOAD_STORAGE_FAILED`。`MultipartOptions` 是 `http::RequestOptions` 的一部分，设置方法见 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 两页。

## Lint

宏生成的代码可以在使用 `#![forbid(unsafe_code)]` 或 `#![forbid(missing_docs)]` 的 crate 中编译。
