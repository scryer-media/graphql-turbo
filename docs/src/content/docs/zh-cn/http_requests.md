---
title: HTTP 请求
---

本页的内容同时适用于 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md)。设置在 `http::RequestOptions` 中。

## 接受哪些请求

`POST` 请求的内容类型必须是 `application/json` 或 `application/graphql-response+json`；启用特性 `multipart` 后也可以是 `multipart/form-data`。其他正文以状态 415 拒绝。

`GET` 请求的 URL 中有 `query`、`operationName`、`variables` 和 `extensions`，后两者是 JSON。它只执行查询：对变更的回答是状态 405。

任何网页都能让浏览器带着用户的 cookie 向你的服务端发送某些请求，这称为跨站请求伪造。因此，multipart 请求和 `GET` 请求如果没有请求头 `x-graphql-turbo-preflight` 或 `apollo-require-preflight`，或者它的值为空，就会以状态 400 被拒绝。只有在浏览器询问过你的服务端之后，网页才能发送这些头。`GET` 请求也可以改用 JSON 的内容类型。

`also_preflight_headers` 添加一个你的客户端已经在发送的头，`only_preflight_headers` 替换这两个头。`preflight_check(false)` 关闭这项检查：通过 cookie 识别用户的服务端这时需要其他保护。

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .also_preflight_headers(["x-own-client"])
    .max_batch_size(10)
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_file_size(10 * 1024 * 1024));
# assert_eq!(options.max_batch_size, 10);
```

[限制](limits.md#通过-http-的请求)列出了可以限制的所有内容和默认值。

## 批量请求

正文可以是请求的列表，回答则是它们的响应的列表，状态为 200，除非整个列表被拒绝。这些请求同时运行，变更也是如此，因此必须先完成的内容请放在单独的请求中发送。不需要批量请求的服务端设置 `allow_batch(false)`。

## 状态和内容类型

已经执行的请求状态是 200，即使其中一些字段失败了。在此之前被拒绝的请求，对每个客户端的状态都相同：

| 状态 | 何时 |
| --- | --- |
| 400 | 正文不是 JSON 或无法解码，或者文档无法解析。 |
| 422 | JSON 不是 GraphQL 请求，例如因为没有 `query`；或者文档、变量或操作的名称与模式不符。超过模式的某个[限制](limits.md)时也是如此。 |
| 405、406、415 | 不支持请求的方法、`Accept` 头、内容类型或压缩方式。 |
| 413 | JSON 或某个文件超过了限制。 |

正文总是 GraphQL 响应，`extensions.code` 说明是哪种错误。[错误码](error_codes.md)列出了每种错误的状态。

`PERSISTED_QUERY_NOT_FOUND` 和 `PERSISTED_QUERY_NOT_SUPPORTED` 的状态也是 200：它们不是失败，而是告诉客户端发送查询。

请求头 `Accept` 决定内容类型。写明 `application/graphql-response+json` 的客户端，如果没有更优先选择 `application/json`，就会得到前者；对于状态为 200 的响应，其他客户端都得到 `application/json`。错误会以 `application/graphql-response+json` 发送给每个接受它的客户端，包括使用 `*/*` 或没有这个头的客户端，只对其余的客户端使用 `application/json`。

两种类型都不接受的客户端，在执行任何内容之前就以状态 406 被拒绝。`accept_check(false)` 用于以其他类型（例如 `text/event-stream`）回答的处理函数。

对同时有 `data` 和 `errors` 的响应使用状态 200 是有意的：GraphQL over HTTP 的草案也为这种响应提到了 294，但这个状态没有注册，而且草案自己的示例中也有使用 200 的。

有些客户端把 200 以外的任何状态都当作网络故障，不显示正文中的错误。对于它们，`RequestOptions::default().legacy_status(true)` 使每个能够读取的 GraphQL 请求在响应为 `application/json` 时都以状态 200 回答。

## 响应头

Resolver 用 [`Context::insert_http_header`](context.md#响应头) 设置头。`Cache-Control` 来自各字段的[缓存控制](cache_control.md)，对于带有错误的响应则是 `no-store`。

## 请求有变化的内容

启用特性 `persisted-queries` 后，`conditional_get(true)` 使 `GET` 请求的响应带有 `ETag`。客户端发回这个标签时，如果响应仍然相同，就会得到没有正文的 `304 Not Modified`。详见[缓存控制](cache_control.md#条件请求)。

## 压缩

本库既不压缩也不解压。如果请求带有 `Content-Encoding`，而处理函数前面没有任何东西解码它，请求会以状态 415 被拒绝。`RequestOptions` 的限制计算的是解压之后的字节，超过限制时就停止读取，因此很小的正文不会在内存中变得很大。集成的各页说明了相应的层。

## 自己的服务器

集成中的代码很少。`http::check_request` 根据方法和请求头决定是否读取请求，并说明 GraphQL 请求在哪里：`RequestSource::QueryString`、`Json` 或 `Multipart`。`http::parse_query_string` 和 `http::receive_batch_body` 读取它。`BatchResponse::into_http` 给出状态、响应头和正文。

```rust
# extern crate graphql_turbo;
use graphql_turbo::{http::parse_query_string, *};

struct Query;

#[Object]
impl Query {
    async fn add(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}

# #[tokio::main]
# async fn main() {
let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let query = "query=query($a:Int!){add(a:$a,b:2)}&variables={\"a\":1}";
let request = parse_query_string(query).unwrap();
let response = BatchResponse::from(schema.execute(request).await).into_http();
assert_eq!(response.status(), 200);
assert_eq!(response.body(), br#"{"data":{"add":3}}"#);
# }
```
