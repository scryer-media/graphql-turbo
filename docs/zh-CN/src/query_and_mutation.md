# 查询和变更

## 查询根对象

查询根对象是一个 GraphQL 对象，定义类似其它对象。查询对象的所有字段 Resolver 函数是并发执行的。

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;
# #[derive(SimpleObject)]
# struct User { a: i32 }

struct Query;

#[Object]
impl Query {
    async fn user(&self, username: String) -> Result<Option<User>> {
        // 在数据库中查找用户
#        todo!()
    }
}

```

## 变更根对象

变更根对象也是一个 GraphQL，但变更根对象的执行是顺序的，只有第一个变更执行完成之后才会执行下一个。

下面的变更根对象提供用户注册和登录操作：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Mutation;

#[Object]
impl Mutation {
    async fn signup(&self, username: String, password: String) -> Result<bool> {
        // 用户注册
#        todo!()
    }

    async fn login(&self, username: String, password: String) -> Result<String> {
        // 用户登录并生成 token
#        todo!()
    }
}
```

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

这个请求头表明请求不是由其它网页让浏览器发出的：网页可以向任何服务器发送 multipart 请求，但只有在浏览器先询问过该服务器之后才能带上这个请求头。没有 `x-graphql-turbo-preflight` 或 `apollo-require-preflight` 的 multipart 请求会被拒绝。

`http::MultipartOptions` 用于设置这类请求的限制。默认情况下，单个文件最大 256 MiB，每个请求最多 64 个文件。没有启用 `tempfile` 特性时，文件保存在内存中，总大小最大 64 MiB。设为 `None` 可以取消其中的限制。超过限制的请求会被拒绝；服务器无法保存文件时，状态码为 500，代码为 `UPLOAD_STORAGE_FAILED`。`MultipartOptions` 是 `http::RequestOptions` 的一部分，设置方法见 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 两页。
