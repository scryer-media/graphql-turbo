---
title: Cargo 特性
---

默认启用 `resolvers` 和 `serde_json`。下面的配置还支持基于 Tokio 的批量加载、GraphiQL 编辑器和 `uuid` crate。

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", features = ["dataloader", "tokio", "graphiql", "uuid"] }
```

## 请求

| 特性 | |
| --- | --- |
| `multipart` | 接受[上传的文件](query_and_mutation.md#文件上传)，并把它们保存在内存中。 |
| `tempfile` | 同上，但文件保存在临时文件中。包含 `multipart`。 |
| `persisted-queries` | [持久化查询](persisted_queries.md)，以及 [`GET` 请求的 `ETag`](cache_control.md#条件请求)。 |
| `graphiql` | [GraphiQL](graphiql.md) 的页面。 |

## 模式

| 特性 | |
| --- | --- |
| `resolvers` | 执行请求所需的一切。默认启用。不带它的构建[只能写出模式](sdl_export.md#不带-resolver-的构建)。 |
| `dynamic-schema` | [在运行时创建的模式](dynamic_schema.md)。 |
| `incremental-delivery` | 用于查询和变更的 `@defer` 和 `@stream`，依据规范的一份草案。见 [HTTP 请求](http_requests.md#分成多个部分的响应)。 |
| `dataloader` | [DataLoader](dataloader.md)。 |
| `tokio` | 提供 `TokioSpawner` 和 `TokioTimer`，用 Tokio 驱动加载器。还需单独启用 `dataloader`。 |
| `regex` | [校验器](input_value_validators.md) `regex`。 |
| `grow-stack` | 为[嵌套更深的请求](limits.md#更深的请求)增加栈。需要 C 编译器。 |

## 标量

它们的格式见[标量](scalars.md)。

| 特性 | |
| --- | --- |
| `chrono`、`chrono-duration`、`chrono-local`、`chrono-tz` | `chrono` 和 `chrono-tz` 的类型。 |
| `time`、`jiff` | 这些 crate 的类型。 |
| `uuid`、`url`、`bytes`、`secrecy` | 这些 crate 的类型。`resolvers` 会启用 `bytes`。 |
| `decimal` | crate `rust_decimal` 的 `Decimal`。 |
| `big-numbers` | `BigInt` 和 `BigDecimal`。 |
| `string_number` | `StringNumber`。 |

## 扩展

| 特性 | |
| --- | --- |
| `apollo_tracing`、`log`、`tracing` | 各有一个[扩展](extensions_available.md)。 |

## JSON

| 特性 | |
| --- | --- |
| `serde_json` | 用 `serde_json` 读写 JSON，并与它的类型相互转换。默认启用。 |
| `sonic-rs` | 用 `sonic-rs` 读写 JSON，即使 `serde_json` 也已启用。 |
| `raw_value` | 原样写出 `serde_json` 的 `RawValue`。 |

不带 `serde_json` 的构建：

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", default-features = false, features = ["resolvers", "sonic-rs"] }
graphql-turbo-axum = { version = "2.0.0", default-features = false, features = ["sonic-rs"] }
```

## 哈希表

哈希表使用 `foldhash`。`hash-rapidhash` 改用 `rapidhash`，`hash-siphash` 改用标准库的哈希；两者都启用时也使用后者。

## 其他 crate

| Crate | 特性 |
| --- | --- |
| `graphql-turbo-axum` | `serde_json`（默认）、`sonic-rs`、`incremental-delivery`、`ws` |
| `graphql-turbo-actix-web` | `serde_json`（默认）、`sonic-rs`、`incremental-delivery`、`ws` |
| `graphql-turbo-extras` | `email-address` 和 `serde_json`（默认）、`sonic-rs`、`opentelemetry` |
