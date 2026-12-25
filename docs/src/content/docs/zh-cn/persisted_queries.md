---
title: 持久化查询
---

客户端可以用 GraphQL 文档的 SHA-256 哈希代替原文，从而缩短请求，尤其是 `GET` 的 URL。哈希只标识文档，变量仍需随每个请求发送。

这需要特性 `persisted-queries`。它对 `POST` 和 `GET` 请求、WebSocket 以及静态和动态模式的作用相同。

请求在它的扩展中用十六进制数字写出哈希，以此指定查询：

```json
{
  "variables": { "id": 5 },
  "extensions": {
    "persistedQuery": { "version": 1, "sha256Hash": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38" }
  }
}
```

## 模式

`SchemaBuilder::persisted_queries` 从三种方式中选择一种：

- `PersistedQueries::Off` 是默认值，每个查询都从文本执行。
- `PersistedQueries::Automatic` 允许客户端登记查询。客户端先只发送哈希。如果服务器不认识它，客户端就把哈希和文本一起发送，服务器在查询有效时登记它。
- `PersistedQueries::Allowlist` 只执行你载入的清单中的查询。它适用于只供你自己的客户端使用的 API。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
use graphql_turbo::persisted_queries::PersistedQueries;

# struct Query;
# #[Object]
# impl Query {
#     async fn version(&self) -> &str { "1.0" }
# }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Automatic { store: None })
    .document_cache(DocumentCacheOptions {
        entries: 2_000,
        ..Default::default()
    })
    .finish().unwrap();
```

<figure class="diagram">
<figcaption>自动模式下首次未命中缓存</figcaption>
<div class="endpoints"><span>客户端</span> <span>服务端</span></div>
<div class="wire"><span>客户端 · 仅哈希</span></div>
<div class="wire back"><span>服务端 · PERSISTED_<wbr>QUERY_<wbr>NOT_<wbr>FOUND</span></div>
<div class="wire"><span>客户端 · 哈希和查询文本</span></div>
<div class="wire back"><span>服务端 · 校验并执行后的结果</span></div>
<div class="wire"><span>客户端 · 同一哈希，新的变量</span></div>
<div class="wire back"><span>服务端 · 新变量对应的结果</span></div>
</figure>

上图假设缓存能容纳该文档。文档之后可能被淘汰，所以即使登记成功，客户端也要能处理后续未命中的情况。严格的允许列表模式不接受这种方式登记的新操作。

## 保存的内容

已登记的查询在校验和规划之后，保存在模式的文档缓存中，与客户端以文本发送的查询放在一起。`DocumentCacheOptions` 限制它们的数量、它们连同附属内容占用的字节数、单个文本的长度以及保存的时间。没有设置 `document_cache` 时，最多 1,024 项和 32 MiB，单个文本最多 128 KiB，没有时间限制。

两种查询共用这些限制。总量超出时，占用超过一半的那一种会放弃其中最久没有使用的查询。因此，无论客户端以文本发送多少查询，都不能把已登记的查询挤出它们的那一半。

多个服务器可以通过 `QueryStore` 共享已登记查询的文本。服务器自己没有某个哈希时会向它查询，并像校验客户端发来的查询一样校验得到的内容。

```rust
# extern crate graphql_turbo;
# use std::{collections::HashMap, sync::{Arc, Mutex}};
# use graphql_turbo::*;
use graphql_turbo::{
    extensions::BoxFuture,
    persisted_queries::{QueryHash, QueryStore},
};

struct Shared(Mutex<HashMap<[u8; 32], Arc<str>>>);

impl QueryStore for Shared {
    fn get<'a>(&'a self, hash: &'a QueryHash) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let texts = self.0.lock().ok()?;
            texts.get(hash.as_bytes()).map(|text| text.to_string())
        })
    }

    fn set(&self, hash: QueryHash, query: Arc<str>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(mut texts) = self.0.lock() {
                texts.insert(*hash.as_bytes(), query);
            }
        })
    }
}
```

## 查询清单

`Schema::load_persisted_queries` 接收清单。它可以是下面这种形式的文件，由 `PersistedQueryManifest` 从 JSON 读取：

```json
{
  "version": 1,
  "hash": "sha256",
  "operations": [
    { "id": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38", "name": "Typename", "body": "{__typename}" }
  ]
}
```

`id` 是 `body` 的哈希，`name` 只用于错误消息。其他字段会被忽略。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
#     async fn version(&self) -> &str { "1.0" }
# }
use graphql_turbo::persisted_queries::{PersistedQueries, PersistedQueryManifest};

# fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Allowlist { ad_hoc: false })
    .finish().unwrap();

# let file = br#"{
#   "version": 1,
#   "operations": [{
#     "id": "ecf4edb46db40b5132295c0291d62fb65d6759a9eedfa4d5d612dd5ec54a6b38",
#     "name": "Typename",
#     "body": "{__typename}"
#   }]
# }"#;
let manifest: PersistedQueryManifest = json::from_slice(file)?;
schema.load_persisted_queries(manifest)?;
# Ok(())
# }
```

`PersistedOperation::new(name, body)` 计算 `id`，`PersistedQueryManifest::to_json` 或 `write_json` 写出清单。操作按 `id` 排序，所以相同的操作总是得到相同的文件。

模式不会交还查询的文字。`PersistedQueryManifest::into_list` 得到 `PersistedQueryList`，它的 `get` 按 `QueryHash` 查找操作，`iter` 给出所有操作。它的克隆共享这些操作。

每个操作都会按照模式及其限制进行校验。如果有操作有误，`load_persisted_queries` 返回 `LoadError`，其中指出每个有误的操作及其原因，之前载入的清单保持不变。运行中的服务器可以随时载入新的清单，新清单会整体取代旧清单。在载入第一个清单之前，所有查询都会被拒绝。

客户端可以用哈希或文本发送清单中的查询。使用 `ad_hoc: true` 时，其他文本也可以执行，这在开发时很方便。

## 错误

被拒绝的请求有一个错误，其扩展中带有 `code`；响应带有 `Cache-Control` 头，使它不会进入缓存：

| 错误码 | 原因 |
|---|---|
| `PERSISTED_QUERY_NOT_FOUND` | 哈希未知。客户端应连同文本一起发送。 |
| `PERSISTED_QUERY_NOT_SUPPORTED` | 使用的是 `Off`，并且没有文本。 |
| `PERSISTED_QUERY_HASH_MISMATCH` | 哈希与文本不符。 |
| `PERSISTED_QUERY_NOT_IN_LIST` | 查询不在清单中。 |
| `PERSISTED_QUERY_INVALID` | `persistedQuery` 不是上述形式，或者它的 `version` 不是 1。 |

## GET 请求和 CDN

带有哈希的 `GET` 请求的 URL 很短，并且对每个客户端都相同：`?extensions={"persistedQuery":{"version":1,"sha256Hash":"…"}}&variables={"id":5}`，其中两个值都要进行百分号编码。如果响应带有 `Cache-Control` 头，CDN 就可以保存它；集成库会根据字段的[缓存控制](cache_control.md)设置这个头。使用 `RequestOptions::conditional_get` 时，响应还带有 `ETag`，[已经有该响应的客户端](cache_control.md#条件请求)会得到没有正文的响应。

`GET` 请求只执行查询，从哈希得到的操作也是如此。它需要头 `x-graphql-turbo-preflight` 或 `apollo-require-preflight`，或者 JSON 内容类型。CDN 必须传递该头，但不需要把它放进缓存键。

## 计数

[扩展](extensions_inner_working.md)的方法 `persisted_query` 会得到 `PersistedQueryEvent`：`Hit`、`Miss`、`Registered`，或者带有原因的 `Refused`。其中不包含查询的文本。

## 哈希计算

SHA-256 使用 AArch64 和 x86-64 处理器为它提供的指令。没有这些指令的 x86-64 处理器执行可移植的代码。
