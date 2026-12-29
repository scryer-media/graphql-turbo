---
title: 从 async-graphql 迁移
---

本章适用于使用 axum 或 actix-web 的应用，从 async-graphql 7.x 或 8.0.0 候选版本迁移到 graphql-turbo 2.0.0。graphql-turbo 的版本号从 1.0.0 重新开始，不延续 async-graphql 的版本号。大多数解析函数的签名可以保留。迁移时既要检查 Rust 构建，也要验证客户端看到的行为。

1. 更新[依赖](#开始之前)，选择 [Cargo 特性](#cargo-特性)。
2. 根据编译器提示查阅[编译错误表](#编译错误)，通过链接查看模式构建、标量、错误、校验器和解析函数的变化。
3. 即使构建成功，也要测试[不会报错的变化](#不会报错的变化)。重点检查整数范围、文档校验和 HTTP 状态码处理。
4. 检查[集成](#集成)、[解析器](#解析器)和[已移除的内容](#已移除的内容)，最后核对[检查清单](#检查清单)。

已经使用 graphql-turbo 1.0.0 的应用只需要处理[此后的变化](#从-graphql-turbo-100-升级)。

## 开始之前

### 包

| 以前 | 现在 |
| --- | --- |
| `async-graphql` | `graphql-turbo` |
| `async-graphql-axum` | `graphql-turbo-axum` |
| `async-graphql-actix-web` | `graphql-turbo-actix-web` |
| `async-graphql-extras` | `graphql-turbo-extras` |
| `async-graphql-parser` | `graphql-turbo-parser` |
| `async-graphql-value` | `graphql-turbo-value` |
| `async-graphql-derive` | `graphql-turbo-derive` |

需要 Rust 1.97 或更高版本。

不必修改导入语句。Cargo 可以让新的包沿用旧的名字，宏也能找到它：

```toml
[dependencies]
async-graphql = { package = "graphql-turbo", version = "2.0.0", features = ["dynamic-schema", "graphiql", "tempfile"] }
async-graphql-axum = { package = "graphql-turbo-axum", version = "2.0.0", features = ["ws"] }
axum = "0.8"
```

`use async_graphql::*;` 照常编译。如果编辑器在宏中显示编译器没有的错误，请在 crate 的根部加上 `extern crate async_graphql as graphql_turbo;`。

一次构建中所有与你的模式共享类型的 crate 都必须使用同一个包。自身依赖 `async-graphql` 的库使用的是另一套 trait，它的类型没有实现 `graphql-turbo` 的 trait。

## Cargo 特性

### 特性

**如果写了 `default-features = false`，请写明 `resolvers`。**这是一个新的默认特性，没有它，宏不会编译你的解析函数。这样的构建用于[把 Schema 写入文件](compile_time.md)的程序：它包含各种类型和 `Schema::sdl`，但没有内省、`Schema::execute`、`Request` 等执行请求所需的内容，也不需要任何 JSON 库。axum 和 actix-web 的集成会启用它。

默认只启用 `resolvers` 和 `serde_json`。async-graphql 的默认特性还包括 `dynamic-schema`、`graphiql` 和 `tempfile`。

| 你使用了 | 现在 |
| --- | --- |
| `async_graphql::dynamic` | 启用 `dynamic-schema`，它会启用 `resolvers` |
| `http::GraphiQLSource` | 启用 `graphiql` |
| 上传 | 启用 `tempfile` 把文件放在磁盘上，或只启用 `multipart` 把文件放在内存中。**两者都不启用时仍能编译，但每次上传都会得到状态码 415** |
| 通过 WebSocket 的订阅 | 启用 `graphql-turbo-axum` 或 `graphql-turbo-actix-web` 的 `ws` |
| 校验器 `regex` | 启用 `regex`。与以前一样，表达式会在值的任意位置中查找：[针对整个值的规则写成 `^…$`](input_value_validators.md#正则表达式) |
| `apollo_persisted_queries` | 启用 `persisted-queries`，参见[相应章节](persisted_queries.md) |
| axum 的 `serve`、`axum::Json` | 启用 `axum` 的 `http1`、`tokio` 和 `json`，或保留 `axum` 的默认特性。集成不再启用它们 |

以下是新的特性：

| 特性 | 作用 |
| --- | --- |
| `resolvers` | 编译解析函数以及执行请求所需的其他代码。默认启用 |
| `bytes` | 将 `bytes` crate 的 `Bytes` 用作标量。随 `resolvers` 启用 |
| `chrono-local` | `chrono::DateTime<Local>` 的标量。随 `resolvers` 和 `chrono` 启用 |
| `serde_json` | 用 serde_json 读写 JSON，并提供与其类型之间的转换。默认启用 |
| `sonic-rs` | 用 sonic-rs 读写 JSON，即使同时启用了 `serde_json` |
| `hash-rapidhash` | 库内部的哈希表使用 rapidhash 代替 foldhash |
| `hash-siphash` | 使用标准库的哈希算法，即使同时启用了 `hash-rapidhash` |
| `incremental-delivery` | 用于查询和变更的 `@defer` 和 `@stream`，以[分部分的响应](http_requests.md#分部分的响应)发送 |

启用 `resolvers` 时，`serde_json` 和 `sonic-rs` 必须启用其中一个，所以写 `default-features = false` 时两者都要写明：

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", default-features = false, features = ["resolvers", "sonic-rs", "tempfile"] }
graphql-turbo-axum = { version = "2.0.0", default-features = false, features = ["sonic-rs", "ws"] }
```

`graphql-turbo-extras` 和两个集成也有这两个 JSON 特性。

一个使用上传、GraphiQL、动态模式和订阅的应用，以前：

```toml
[dependencies]
async-graphql = { version = "7", features = ["bigdecimal", "apollo_persisted_queries"] }
async-graphql-axum = "7"
```

现在：

```toml
[dependencies]
graphql-turbo = { version = "2.0.0", features = ["dynamic-schema", "graphiql", "tempfile", "big-numbers", "persisted-queries"] }
graphql-turbo-axum = { version = "2.0.0", features = ["ws"] }
```

### 其他 crate 的特性

有些其他 crate 的特性以前因为 async-graphql 需要而处于启用状态。你自己的 crate 如果用到，必须自行启用：

| 你使用了 | 启用 |
| --- | --- |
| `default-features = false` 的 `graphql-turbo-value` 的 `Value::Binary` | `graphql-turbo-value` 的 `bytes`。没有它时，`Binary` 中的值是该 crate 自己的类型，而不是 `bytes::Bytes`。`graphql_turbo_value::Bytes` 是两者共同的名称 |
| 对解析后文档的类型使用 `serde` | `graphql-turbo-parser` 的 `serde`。`Pos` 始终支持 |
| `bytes::Bytes` 的 `serde` 支持 | `bytes` 的 `serde` |
| 通过 `async_graphql::futures_util` 使用 `Sink`，或宏 `join!` 和 `select!` | `futures-util` 的 `sink`，或 `async-await-macro` |
| `#[tracing::instrument]` | `tracing` 的 `attributes`，它是 `tracing` 的默认特性之一 |
| `date!`、`datetime!` 等 `time` 的宏 | `time` 的 `macros` |
| `Uuid::new_v4` | `uuid` 的 `v4` |
| 通过名称使用 `jiff` 的时区 | `jiff` 的默认特性 |

```toml
[dependencies]
graphql-turbo-parser = { version = "2.0.0", features = ["serde"] }
bytes = { version = "1", features = ["serde"] }
futures-util = { version = "0.3", features = ["sink", "async-await-macro"] }
```

## 编译错误

按构建时出现的顺序排列：先是 Cargo 和导入，然后是宏，最后是类型。

| 编译器的提示 | 参见 |
| --- | --- |
| ``enable the feature `serde_json` or `sonic-rs` `` | [特性](#特性) |
| ``unresolved import `async_graphql::dynamic` ``，或 `GraphiQLSource`、`GraphQLSubscription` 等需要特性的名称 | [特性](#特性) |
| ``cannot find type `FieldResult` in crate `async_graphql` ``，或 `FieldError` | [不再导出的内容](#不再导出的内容) |
| ``cannot find `async_trait` in `async_graphql` ``、``unresolved import `async_graphql::static_assertions_next` `` | [不再导出的内容](#不再导出的内容) |
| ``method `resolve` is not a member of trait `OutputType` `` | [手写的类型](#手写的类型) |
| ``lifetime parameters do not match the trait definition``（使用 `#[async_trait]` 时）、``method `request` has an incompatible type for trait``（不使用时） | [扩展和指令](#扩展和指令) |
| ``unresolved import `graphql_turbo::futures_util` ``、``no method named `execute` found for struct `Schema` ``，或 `graphql_turbo` 中没有 `Request`、`Response`、`extensions` | 没有启用 `resolvers`：[特性](#特性) |
| ``no method named `execute` found for enum `Result` `` | [`finish` 返回 `Result`](#finish-返回-result) |
| ``the `?` operator can only be applied to values that implement `Try` `` | [直接调用解析函数](#直接调用解析函数)、[上传](#上传) |
| ``method `is_valid` is not a member of trait `ScalarType` `` | [自定义标量](#自定义标量) |
| ``no method named `only_introspection` found for struct `Request` `` | `Request::introspection_only`，与 `BatchRequest` 和 `SchemaBuilder` 一致 |
| ``no function or associated item named `items` found for enum`` | [枚举的成员](#枚举的成员) |
| ``the validators `minimum`, `maximum` and `multiple_of` check numbers`` | [你自己的数字类型](#你自己的数字类型) |
| ``expected `&Pattern`, found `&str` `` | [正则表达式的模式](#正则表达式的模式) |
| ``expected tuple struct or tuple variant, found enum `SchemaError` `` | [`SchemaError` 有多个变体](#schemaerror-有多个变体) |
| `Scalar::validator` 处的 ``expected `Result<(), _>`, found `bool` `` | [动态模式的值](#动态模式的值) |
| `SimpleObject` 上的 `validator`、`default` 或 `secret` 被拒绝 | [用于输入的属性](#用于输入的属性) |
| `rename_args`、`input_name`、`key`、`getters` 或 `complex` 被拒绝，或 `derived` 缺少 `name` 或 `into` | [用于输入的属性](#用于输入的属性) |
| ``the trait `graphql_turbo::Output` is not dyn compatible`` | `Output` 不能用作 trait 对象。使用带 `Union` 或 `Interface` 的枚举，或者你自己的 trait，并在 `impl dyn YourTrait` 上使用 `#[Object]` |
| `LoadError` 的 ``doesn't implement `std::fmt::Display` `` | [DataLoader](#dataloader) |
| ``to be a future that resolves to `Result<Vec<Option<..>>, ..>`, but it resolves to `Result<HashMap<..>, ..>` `` | [DataLoader 的值](#dataloader-的值) |
| ``method `encode_cursor` has an incompatible type for trait`` | [游标连接](#游标连接) |
| ``method `to_value` has an incompatible type for trait`` | [手写的类型](#手写的类型) |
| ``the trait bound `Value: From<f64>` is not satisfied`` | [可空字段中的错误](#可空字段中的错误)、[动态模式的值](#动态模式的值) |
| ``missing field `code` in initializer`` | [带错误码的错误](#带错误码的错误) |
| ``attempted to take value of method `extensions` on type `ServerError` ``，或 `locations`、`path`、`source`，`Error` 也一样 | [带错误码的错误](#带错误码的错误) |
| `.layer(..)` 处的 ``type annotations needed`` | [一次真实迁移中遇到的问题](#一次真实迁移中遇到的问题) |
| `GraphQL` 或 `GraphQLSubscription` 处的 ``struct takes 0 generic arguments but 1 generic argument was supplied`` | [请求的选项](#请求的选项) |
| ``unresolved imports `graphql_turbo_axum::GraphQLProtocol`, `graphql_turbo_axum::GraphQLWebSocket` ``，或 `http::WebSocket` 和 `http::ClientMessage` | [提供 WebSocket 的唯一方式](#提供-websocket-的唯一方式) |
| ``The guard of a whole type cannot use the argument `..` `` | [守卫](#守卫) |
| ``no method named `with_data` found for struct `GraphQLSubscription` `` | [一次真实迁移中遇到的问题](#一次真实迁移中遇到的问题) |
| 解析函数中的 ``implementation of `FnOnce` is not general enough`` | [由借用数据的 future 组成的流](query_and_mutation.md#由借用数据的-future-组成的流)。async-graphql 有同样的限制 |
| ``expected `DocumentCacheOptions`, found `NonZero<usize>` `` | [文档缓存](#文档缓存) |
| ``found struct `IndexMap<_, _, RandomState>` `` | [映射](#映射) |
| ``expected `Value`, found a different `Value` ``、``expected `Number`, found a different `Number` `` | [JSON 类型](#json-类型) |

同名的两个字段、参数或枚举项现在是错误，对不是对象的内容使用 `flatten` 也是。以前这两者都能编译，但会从模式中漏掉一部分。

如果没有任何宏能同时看到这两个字段，`finish` 会返回 `SchemaError::Duplicate`，指出类型和字段，例如 `Film.title`。这适用于 `SimpleObject` 与其 `ComplexObject` 中的字段、`flatten` 加入的字段、`MergedObject` 或 `MergedSubscription` 各成员的字段，以及加到 `Connection` 或 `Edge` 上的字段。如果要使用 `ComplexObject` 中的那个，请在结构体的字段上加 `#[graphql(skip)]`。

## 构建模式

### `finish` 返回 `Result`

`SchemaBuilder::finish` 和 `Schema::new` 会检查模式，并返回 `SchemaError`，说明哪里有什么问题：

以前：

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish()?;
# Ok::<_, SchemaError>(())
```

请从构建模式的函数返回这个错误，不要使用 `expect`：这样启动服务器的程序会说明模式有什么问题，并像遇到其他错误时一样结束。

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;

fn build() -> std::result::Result<AppSchema, SchemaError> {
    Schema::build(Query, EmptyMutation, EmptySubscription).finish()
}
# build().unwrap();
```

`Schema` 没有实现 `Default`。`dynamic::SchemaError` 以前是文本，现在是枚举，也就是 `graphql_turbo::SchemaError`。[`finish` 会拒绝什么](#模式会被检查)见下文。

### `SchemaError` 有多个变体

`dynamic::SchemaError` 以前是只含一段文本的结构体。现在它是枚举，每种原因对应一个变体，字段说明问题在模式的什么位置。它标有 `#[non_exhaustive]`，所以 `match` 需要一个 `_` 分支。

以前：

```rust,ignore
match schema.finish() {
    Err(SchemaError(text)) if text.contains("not found") => eprintln!("A type is missing: {text}"),
    other => { other?; }
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::dynamic::*;

let user = Field::new("user", TypeRef::named("User"), |_| FieldFuture::from_value(None));
let query = Object::new("Query").field(user);
let err = Schema::build("Query", None, None).register(query).finish().unwrap_err();
match &err {
    SchemaError::UnknownType { at, name } => {
        assert_eq!((at.as_str(), name.as_str()), ("Query.user", "User"));
    }
    _ => panic!("{err}"),
}
```

### 模式会被检查

以下是 `finish` 的错误：

- 模式中有两个同名的 Rust 类型（`DuplicateType`），例如两个模块各有一个 `User`，或泛型类型没有为每种用法命名。以前会 panic，在动态模式中则以最后一个为准。
- 与另一个指令同名的指令，例如库自带的 `@deprecated`（`Duplicate`）。以前它会替换另一个指令。请改用其他名称。
- 查询字段 `__schema` 或 `__type`，或与内省类型同名的类型，例如 `__Type`（`ReservedName`）。以前它们会被内省替换。请改用其他名称。
- 你自己的标量与模式中的另一个标量同名，例如在库的 `Long`、`DateTime`、`Duration`、`UUID`、`Bytes` 或 `JSON` 之外又有一个。以前两者都使用先出现的那个。请使用库的标量，或用 `#[Scalar(name = "..")]` 给你的标量换一个名称，客户端会看到这个名称。如果你的标量在客户端看来与库的完全一样，可以把允许重复的名称传给 `Schema::build_with_ignore_name_conflicts`，描述和检查由模式中先出现的类型提供。
- 默认值不属于其类型，或超出 `Int` 的范围。`Json<Value>` 上的 `#[graphql(default)]` 就是一例：它是 `null`，而 `JSON!` 不允许。请使用 `Option<Json<Value>>`。
- 已弃用的必填参数或输入字段。
- 已弃用的字段，而其接口的字段没有弃用。
- 没有任何内容的对象、输入对象、枚举或联合。
- 缺少接口的某个字段，或该字段的类型不同、缺少参数的对象。
- 无效的名称，或以 `__` 开头的名称。如果宏能看到该名称，编译器会直接在那里报错；对于来自 `name_type` 的名称和动态模式，由 `finish` 报告。

请在测试中构建模式，以免到服务器启动时才发现：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
#[test]
fn schema_is_valid() {
    if let Err(err) = Schema::build(Query, EmptyMutation, EmptySubscription).finish() {
        panic!("{err}");
    }
}
```

动态模式在运行时也会检查：不属于字段标量类型的值是该字段的错误，`FieldValue::NULL` 对于对象和列表也是 null。对于没有数据的对象，请返回 `FieldValue::owned_any(())`。

两个同名的类型，以前：

```rust,ignore
mod billing {
    #[derive(SimpleObject)]
    pub struct User { pub iban: String }
}

mod forum {
    #[derive(SimpleObject)]
    pub struct User { pub nick: String }
}
```

现在要给其中一个单独命名。客户端会看到这个名称：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
mod billing {
    # use graphql_turbo::SimpleObject;
    #[derive(SimpleObject)]
    #[graphql(name = "BillingUser")]
    pub struct User { pub iban: String }
}

mod forum {
    # use graphql_turbo::SimpleObject;
    #[derive(SimpleObject)]
    pub struct User { pub nick: String }
}
# struct Query;
# #[Object]
# impl Query {
#     async fn payer(&self) -> billing::User { billing::User { iban: String::new() } }
#     async fn author(&self) -> forum::User { forum::User { nick: String::new() } }
# }
# Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
```

### 动态模式的指令

`finish` 会根据定义检查类型系统指令的每次使用：所在的位置、参数，以及是否可以重复。没有定义的指令以前只会写入 SDL，现在是 `SchemaError::UnknownDirective`，所以要用 `type_directive` 添加定义。

以前：

```rust,ignore
let speed = Field::new("speed", TypeRef::named(TypeRef::FLOAT), |_| FieldFuture::from_value(None))
    .directive(Directive::new("unit").argument("name", Value::from("m/s")));
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(speed))
    .finish()?;
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Value, dynamic::*};
let unit = DirectiveDefinition::new("unit")
    .argument(InputValue::new("name", TypeRef::named_nn(TypeRef::STRING)))
    .location(DirectiveLocation::FIELD_DEFINITION);
let speed = Field::new("speed", TypeRef::named(TypeRef::FLOAT), |_| FieldFuture::from_value(None))
    .directive(Directive::new("unit").argument("name", Value::from("m/s")));
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(speed))
    .type_directive(unit)
    .finish()?;
# Ok::<_, SchemaError>(())
```

启用 `enable_federation` 或有实体时，联邦 SDL 导入的指令不需要定义。你自己的指令不能命名为 `deprecated`、`specifiedBy` 或 `oneOf`（`SchemaError::BuiltinDirective`）：请使用 `deprecation`、`specified_by_url` 和 `oneof`。

### 动态模式的值

对于对象和列表，`FieldValue::NULL` 也是 null。以前它是一个对象，其字段会继续解析。没有数据的对象请返回 `FieldValue::owned_any(())`。`Int`、`Float`、`String`、`Boolean` 或 `ID` 的值必须属于该类型；浮点数用 `try_from` 传入，因为它可能不是数字。

以前：

```rust,ignore
let status = Object::new("Status")
    .field(Field::new("load", TypeRef::named_nn(TypeRef::FLOAT), |_| {
        FieldFuture::from_value(Some(Value::from(0.5)))
    }));
let query = Object::new("Query")
    .field(Field::new("status", TypeRef::named_nn("Status"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::NULL)) })
    }));
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::{Value, dynamic::*, value};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let status = Object::new("Status")
    .field(Field::new("load", TypeRef::named_nn(TypeRef::FLOAT), |_| {
        FieldFuture::new(async { Ok(Some(Value::try_from(0.5)?)) })
    }));
let query = Object::new("Query")
    .field(Field::new("status", TypeRef::named_nn("Status"), |_| {
        FieldFuture::new(async { Ok(Some(FieldValue::owned_any(()))) })
    }));
# let schema = Schema::build("Query", None, None).register(status).register(query).finish().unwrap();
# let response = schema.execute("{ status { load } }").await.into_result().unwrap();
# assert_eq!(response.data, value!({ "status": { "load": 0.5 } }));
# }
```

每个对象的字段都会同时执行，与静态模式一样。以前只有查询根对象的字段如此。依赖彼此副作用的字段必须合并为一个字段。

`Scalar::validator` 返回原因，而不是 `bool`：

以前：

```rust,ignore
let even = Scalar::new("Even").validator(|value| {
    matches!(value, Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0))
});
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Value, dynamic::Scalar};
let even = Scalar::new("Even").validator(|value| match value {
    Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0) => Ok(()),
    _ => Err("only even numbers"),
});
```

`ObjectAccessor::to_index_map` 取代了 `as_index_map`，返回 `Cow`：字段的参数会为此复制到一个映射中。`get`、`iter`、`keys` 和 `values` 读取参数时不复制。

### 文档缓存

`SchemaBuilder::document_cache` 接受 `DocumentCacheOptions`，而不再是一个数字：

以前：

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(NonZeroUsize::new(500).unwrap())
    .finish();
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .document_cache(DocumentCacheOptions { entries: 500, ..Default::default() })
    .finish()?;
# Ok::<_, SchemaError>(())
```

其他限制是 `bytes`（32 MiB）、`query_bytes`（128 KiB，更长的文档不会保留）和 `time_to_live`（无）。

### SDL 和内省

导出的模式文件会改变一次。类型和字段相同，但是：

- 省略了 `@skip`、`@include`、`@deprecated`、`@specifiedBy` 和 `@oneOf` 的定义，与 graphql-js 的 `printSchema` 相同。用 graphql-js 17 与上一个文件比较时，可能会报告一次 `@deprecated(reason:)` 从 `String` 变为 `String!`，这是它在 graphql-js 17 和本库中的类型。不认识它们的工具需要 `SDLExportOptions::include_builtin_directives`。
- 如果根类型是 `Query`、`Mutation` 和 `Subscription`，且模式没有描述，就没有 `schema` 块。
- 每个有 URL 的标量都会写出 `@specifiedBy`。
- 块字符串无法表示的描述会写成带转义的字符串。
- `Json` 的默认值写成它本身的值，`{a: 1}`。以前是包含 JSON 的字符串，`"{\"a\":1}"`。

在内省中，没有给出原因时 `deprecationReason` 是 `No longer supported`，`possibleTypes` 只有对象，`Int`、`Float` 和 `ID` 只在模式使用它们时出现。

在联邦图中，`_entities` 对每个表示分别回应：找不到或失败的为 `null`，其他的照常返回。以前会全部丢失。

以前：

```rust,ignore
let sdl = schema.sdl_with_options(SDLExportOptions::new().include_specified_by());
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn day(&self) -> Option<Date> { None } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let sdl = schema.sdl();
assert!(sdl.contains("scalar Date @specifiedBy(url:"));
assert!(!sdl.contains("directive @skip"));

// For a tool that does not know `@skip` and the others.
let sdl = schema.sdl_with_options(SDLExportOptions::new().include_builtin_directives());
assert!(sdl.contains("directive @skip"));
```

## 标量

### 自定义标量

`ScalarType::check` 取代了 `is_valid`。它在执行请求的任何部分之前说明拒绝某个值的原因。如果不实现，它会调用 `parse`，所以大多数标量只需删除 `is_valid`：

以前：

```rust,ignore
#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> { /* .. */ }

    fn is_valid(value: &Value) -> bool { matches!(value, Value::Number(_)) }

    fn to_value(&self) -> Value { Value::from(self.0) }
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
struct Even(i32);

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::Number(number) => match number.as_i64().and_then(|n| i32::try_from(n).ok()) {
                Some(n) if n % 2 == 0 => Ok(Even(n)),
                _ => Err("only even numbers".into()),
            },
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    // Only for a scalar that is slow to parse.
    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::Number(number) if number.as_i64().is_some_and(|n| n % 2 == 0) => Ok(()),
            _ => Err("only even numbers".into()),
        }
    }

    fn to_value(&self) -> Value { Value::from(self.0) }
}
# struct Query;
# #[Object]
# impl Query { async fn half(&self, of: Even) -> i32 { of.0 / 2 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
// The request is refused. It was an error of the field, after others had run.
let response = schema.execute("{ half(of: 3) }").await;
assert!(response.is_request_error());
assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
# }
```

### `Int` 是 32 位

Rust 的每种整数类型在模式中都是 `Int`，而 GraphQL 的 `Int` 是 32 位。async-graphql 对 `i64` 或 `u64` 会发送和接受 64 位的数字。本库默认不会：

- 响应中超出范围的数字是该字段的错误。
- 文档、变量或默认值中超出范围的数字会被拒绝。

这涉及 `i64`、`u64`、`isize`、`usize`、`u32` 及其 `NonZero` 类型。请检查 ID、以字节计的大小、计数器和以毫秒计的时间，它们可能只在生产环境中才会超过 2,147,483,647。

有两种办法。第一种是 64 位的标量 `Long`：

```rust
# extern crate graphql_turbo;
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    /// The free space of the disk, in bytes.
    async fn free_space(&self, at_least: Long) -> Long {
        Long(at_least.0.max(3_000_000_000))
    }
}

# #[allow(unused)]
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish().unwrap();
```

该字段在模式中的类型从 `Int` 变为 `Long`。客户端要把变量声明为 `$atLeast: Long!`，使用生成类型的客户端要把 `Long` 映射为 64 位的类型。`u64` 请[定义自己的标量](custom_scalars.md#超过-32-位的整数)。

如果已有自己的 `Long`，请删除它，或按名称导入它。

第二种办法保持模式不变，为整个模式设置 `Int` 的宽度：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn free_space(&self) -> i64 { 3_000_000_000 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .int_width(IntWidth::Bits64)
    .finish()
    .unwrap();
```

这样，响应和请求中的 `Int` 可以是其 Rust 类型能容纳的任何数字，和以前一样。动态模式也有这个设置。默认值是 `IntWidth::Bits32`。

客户端看不到这个设置，因为该类型在内省和 SDL 中仍然叫 `Int`。使用生成类型的客户端会用 32 位保存它，遇到更大的数字时会失败或截断。所以只在所有客户端都是你自己的并且能处理这样的数字时使用，或者在它们支持 `Long` 之前过渡使用。`Long` 这样的标量在两种设置下都能容纳其 Rust 类型的所有数字。

无论类型叫什么，JavaScript 只能精确表示不超过 9,007,199,254,740,991 的整数。

### 日期只有一种格式

`chrono`、`time`和`jiff`的`DateTime`是同一个标量，而且库本身[不依赖它们](custom_scalars.md#日期和时间)就提供这个标量。参数是 RFC 3339 格式的日期和时间，中间是`T`或`t`，并带有偏移量。以下写法以前被其中一些库接受，现在会被拒绝：

- 用空格代替`T`：`2024-02-29 12:30:00Z`。
- 闰秒：`2016-12-31T23:59:60Z`。
- 方括号中的时区：`2024-02-29T12:30:00+01:00[Europe/Vienna]`。`jiff::ZonedDateTime`仍然接受。
- 小数点后超过九位，以及不是四位数的年份。

无论类型来自哪个 crate，一个时间点在响应中只有一种文本：小数部分三位一组，偏移量为零时写作`Z`（`chrono`以前写作`+00:00`），`time::OffsetDateTime`保留其偏移量（以前会转换为 UTC）。它们是同一时间点，读取 RFC 3339 的程序两者都接受。请检查客户端如何读取：Python 3.11 之前的`datetime.fromisoformat`不能读取`Z`，Java 12 之前的`Instant.parse`不能读取`+00:00`。标量无法表示的日期会在其字段上报错：公元 0 年之前或 9999 年之后的年份，以及闰秒。SDL 中该标量的`@specifiedBy`和描述与以前不同。

单独的日期和时间也各有一个名称和一种格式。如果客户端在变量中写了它们的名称，则需要修改：

| Rust 类型 | 以前 | 现在 |
| --- | --- | --- |
| `chrono::NaiveDate` | `NaiveDate` | `Date` |
| `chrono::NaiveTime` | `NaiveTime` | `LocalTime` |
| `chrono::NaiveDateTime` | `NaiveDateTime` | `LocalDateTime` |
| `jiff::civil::Time` | `Time` | `LocalTime` |
| `jiff::Span` | `Duration` | `Span` |

`Date`参数由四位数的年份、两位数的月份和两位数的日组成。`LocalTime`参数必须包含秒，小数点后最多九位，不接受闰秒。`LocalDateTime`参数是两者以`T`相连。`time::PrimitiveDateTime`以前就叫这个名称，现在不再要求小数部分。

`jiff`的类型是其 1 版的类型，其中`Zoned`改名为`ZonedDateTime`；`time`的类型需要 0.3.55 或更高版本。

`bytes::Bytes`是 base64 文本，不再是数字列表，现在也可以作为参数发送。

`chrono::Duration`的文本包含天、小时和分钟：是`PT1H30M`而不是`PT5400S`。参数中的年和月会被拒绝，响应中的负值是其字段的错误。

`jiff::Span`保留年和月，名称改为`Span`。参数是 ISO 8601 格式，例如`P1Y2M`，不再接受`1 year 2 months`这样的文本。如果没有年、月或负值，请返回`jiff::SignedDuration`，它是`Duration`。

`use graphql_turbo::*`现在包含`DateTime`、`Date`、`LocalTime`、`Duration`、`Uuid`、`Long`和`Bytes`。按名称导入的类型（如`use chrono::DateTime`）优先于它。两个通配符导入无法决定使用哪一个，编译器会报错。

不使用日期库时，以前和现在：

```rust,ignore
// features = ["chrono"]
async fn created_at(&self) -> chrono::DateTime<chrono::Utc> { self.created_at }
```

```rust
# extern crate graphql_turbo;
# use std::time::SystemTime;
# use graphql_turbo::*;
# struct Post { created_at: SystemTime }
# #[Object]
# impl Post {
// No feature.
async fn created_at(&self) -> Result<DateTime> { Ok(DateTime::try_from(self.created_at)?) }
# }
```

使用 `chrono` 时类型不变，客户端文档中的名称要改，`$day: NaiveDate!` 改为 `$day: Date!`：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate chrono;
# use graphql_turbo::*;
// Named imports, as both libraries have a `DateTime`.
use chrono::{DateTime, NaiveDate, Utc};

# struct Query;
#[Object]
impl Query {
    async fn next(&self, day: NaiveDate) -> Option<NaiveDate> { day.succ_opt() }

    async fn at(&self, at: DateTime<Utc>) -> DateTime<Utc> { at }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let next = |document: &str| {
    schema.execute(Request::new(document).variables(Variables::from_value(value!({ "day": "2024-02-28" }))))
};
let response = next("query ($day: Date!) { next(day: $day) }").await.into_result().unwrap();
assert_eq!(response.data, value!({ "next": "2024-02-29" }));
assert!(next("query ($day: NaiveDate!) { next(day: $day) }").await.is_err());

let at = |text: &str| schema.execute(format!("{{ at(at: \"{text}\") }}"));
assert!(at("2024-02-29T12:30:00Z").await.is_ok());
assert!(at("2024-02-29 12:30:00Z").await.is_err());
# }
```

### 从 `chrono` 迁移

`chrono` 和 `chrono-tz` 已不再维护。它们的特性会保留，新的类型只会为 `time` 和 `jiff` 添加。迁移时启用 `time` 或 `jiff`，并修改 Rust 中的类型。模式中的名称和响应中的文本不变；由于这些类型是同一个标量，在逐个字段修改期间，一个模式可以同时使用两者。对应的类型以及各 crate 无法表示的值见[其他 crate 的日期和时间](scalars.md#其他-crate-的日期和时间)。

```rust
# extern crate graphql_turbo;
# extern crate jiff;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    // It was `at: chrono::DateTime<Utc>` and `day: chrono::NaiveDate`.
    async fn day(&self, at: jiff::Timestamp) -> jiff::civil::Date {
        at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{ day(at: "2024-02-29T23:30:00-05:00") }"#).await;
assert_eq!(response.into_result().unwrap().data, value!({ "day": "2024-03-01" }));
# }
```

- `DateTime<FixedOffset>` 和 `DateTime<Local>` 保留偏移量。`time::OffsetDateTime` 也保留，而 `jiff::Timestamp` 以 UTC 写出。
- `time` 和 `jiff` 的类型可以读取 `chrono::DateTime<Utc>` 的游标，客户端可以从已有的游标继续。
- 使用 `jiff::tz::TimeZone` 时，请以默认特性依赖 `jiff`，其中包含时区的名称。

### 其他只有一种格式的标量

| Rust 类型 | 以前 | 现在 |
| --- | --- | --- |
| `uuid::Uuid` | 也接受带花括号、`urn:uuid:` 前缀或不带连字符的文本 | 36 个字符，带连字符 |
| `bytes::Bytes` | 数字列表 | base64 文本，即标量 `Bytes` |
| `chrono::Duration` | `P1Y` 是 365 天，负值也会写出 | 只有天、小时、分和秒，且不能为负 |
| `jiff::Span` | `Duration`，也接受 `1 year 2 months` | `Span`，只接受 ISO 8601 |
| `f32`、`f64` | 无穷大或非数字写成 `null` | 该字段的错误 |

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn id(&self, id: Uuid) -> Uuid { id }
    async fn wait(&self, time: Duration) -> Duration { time }
    async fn icon(&self) -> Bytes { Bytes(vec![1, 2]) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let data = schema.execute("{ icon }").await.into_result().unwrap().data;
// It was `[1, 2]` for a `bytes::Bytes`.
assert_eq!(data, value!({ "icon": "AQI=" }));

assert!(schema.execute(r#"{ id(id: "936da01f-9abd-4d9d-80c7-02af85c822a8") }"#).await.is_ok());
assert!(schema.execute(r#"{ id(id: "936da01f9abd4d9d80c702af85c822a8") }"#).await.is_err());
assert!(schema.execute(r#"{ wait(time: "PT5400S") }"#).await.is_ok());
assert!(schema.execute(r#"{ wait(time: "P1Y") }"#).await.is_err());
# }
```

### 默认值

`finish` 会根据类型检查每个默认值。`Json` 的默认值就是值本身，而 `null` 不是 `JSON!` 的值：

以前：

```rust,ignore
#[derive(InputObject)]
struct Filter {
    #[graphql(default)]
    extra: Json<Value>,
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(InputObject)]
struct Filter {
    extra: Option<Json<Value>>,
    // `{a: 1}` in the SDL. It was the string `"{\"a\":1}"`.
    #[graphql(default_with = "Json(value!({ \"a\": 1 }))")]
    settings: Json<Value>,
}
# struct Query;
# #[Object]
# impl Query { async fn find(&self, filter: Filter) -> bool { true } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# assert!(schema.sdl().contains("settings: JSON! = {a: 1}"), "{}", schema.sdl());
```

### 标量和 ID

`ID` 可以由字符串、字符、整数和 UUID 创建，不再接受所有实现了 `Display` 的类型。其他类型请写 `ID(value.to_string())`。

`#[graphql(default = ..)]` 中的整数字面量必须在参数类型的范围内。

以前：

```rust,ignore
let id = ID::from(address);
```

现在：

```rust
# extern crate graphql_turbo;
# use std::net::Ipv4Addr;
# use graphql_turbo::ID;
# let address = Ipv4Addr::LOCALHOST;
let id = ID(address.to_string());
assert_eq!(id, "127.0.0.1");
assert_eq!(ID::from(5), "5");
```

## 错误

### 带错误码的错误

`Error` 和 `ServerError` 有了字段 `code`，类型为 `Option<ErrorCode>`。请使用构造函数。

以前：

```rust,ignore
let err = Error {
    message: "The name is taken.".to_string(),
    source: None,
    extensions: Some(values),
};
let code = err.extensions.as_ref().and_then(|it| it.get("code"));
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode};

// A message only, as before.
let err = Error::new("The name is taken.");
assert_eq!(err.code, None);

// With one of the codes of the library.
let err = Error::coded(ErrorCode::BadUserInput, "The name is taken.");
assert_eq!(err.code, Some(ErrorCode::BadUserInput));
```

你自己写在 `extensions.code` 中的错误码保持不变。`ErrorCode` 标有 `#[non_exhaustive]`，所以 `match` 需要 `_` 分支。

这两种错误现在各占 40 字节，只剩 `message` 和 `code` 两个字段。其余字段变成了方法，所以不能再以字面量构造错误：

| 以前 | 现在 |
|---|---|
| `err.locations`、`err.path` | `err.locations()`、`err.path()`，返回切片 |
| `err.extensions.as_ref().and_then(\|it\| it.get("a"))` | `err.extensions().get("a")`，不再是 `Option`，没有扩展时为空 |
| `err.extensions = Some(values)` | `err.with_extensions(values)`，或用 `err.extensions_mut()` 修改 |
| `Error` 的 `err.source` | `err.source::<T>()`，用 `err.with_source(value)` 设置 |
| `ServerError { path, ..err }` | `err.with_path(path)`，另有 `with_locations` |
| 从 `err.extensions` 读取 `code` | `err.sent_code()`，返回你的错误码或库的错误码 |
| 用 `ServerError::new(err.message, None)` 和 `Error` 的其余字段构造 | `err.into_server_error_without_position()` |

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode, ErrorExtensionValues, PathSegment, Pos};

// Takes the place of a literal.
let err = Error::new("The name is taken.")
    .with_code(ErrorCode::BadUserInput)
    .with_source(std::fmt::Error)
    .with_extensions(ErrorExtensionValues::from_iter([("field", "name")]));
assert!(err.source::<std::fmt::Error>().is_some());

// The same methods are on `ServerError`, and those for the place of the error.
let mut err = err
    .into_server_error(Pos { line: 1, column: 3 })
    .with_path(vec![PathSegment::Field("rename".to_string())]);
err.extensions_mut().set("retry", false);
assert_eq!(err.locations(), [Pos { line: 1, column: 3 }]);
assert_eq!(err.path().len(), 1);
assert!(err.extensions().get("field").is_some());
```

字段 `code` 只有库的错误码，`extensions()` 只有在那里设置的内容。要读取客户端收到的错误码，请使用 `sent_code()`，这是唯一的方法；`sent_extensions()` 包含发送的全部扩展。以自己的格式转发错误的服务器需要使用其中之一，否则会丢失库的错误码：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Error, ErrorCode, ErrorExtensionValues, Value};

let err = Error::coded(ErrorCode::BadUserInput, "The name is taken.")
    .into_server_error_without_position();
assert!(err.extensions().is_empty());
assert_eq!(err.sent_code(), Some("BAD_USER_INPUT"));
let sent: ErrorExtensionValues = err.sent_extensions();
assert_eq!(sent.get("code"), Some(&Value::from("BAD_USER_INPUT")));
```

`Response` 也不能再以字面量构造，请使用 `Response::new`、`Response::from_errors` 或 `Response::default`。

### 错误的文字

`Error` 没有实现 `Display`，因为所有实现了它的类型都能通过 `?` 变成 `Error`。它的文字是 `err.message`。库的其他错误都实现了 `Display` 和 `std::error::Error`，只有 `InputValueError` 因同样的原因除外，另外还有 [`LoadError`](#dataloader)。

### 错误码

库产生的每个错误在 `extensions.code` 中都有错误码，例如 `GRAPHQL_PARSE_FAILED`、`GRAPHQL_VALIDATION_FAILED`、`BAD_USER_INPUT` 或 `QUERY_TOO_DEEP`。许多消息的文字与以前不同，其中来自请求的值会被截短。请匹配错误码，而不是消息。`ErrorCode` 列出了所有错误码。解析函数的错误保留你给出的错误码，没有时不会添加。

`maximum` 等校验器的错误有[自己的错误码](input_value_validators.md#客户端得到什么)，例如 `VALUE_TOO_LARGE`，扩展中带有限制和实际值。无效的 `regex` 模式以前会拒绝所有值，现在是 `finish` 的错误。

关闭内省时，查询模式的字段是错误码为 `INTROSPECTION_DISABLED` 的错误。以前它们是 `null`。

以前：

```rust,ignore
if response.errors[0].message.contains("greater than") { /* .. */ }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn page(&self, #[graphql(validator(maximum = 100))] size: i32) -> i32 { size }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ page(size: 500) }").await;
let err = &response.errors[0];
assert_eq!(err.code, Some(ErrorCode::ValueTooLarge));
assert_eq!(err.extensions().get("limit"), Some(&Value::from(100)));
assert_eq!(err.extensions().get("actual"), Some(&Value::from(500)));

let response = schema.execute("{ pages }").await;
assert_eq!(response.errors[0].sent_code(), Some("GRAPHQL_VALIDATION_FAILED"));
# }
```

### DataLoader

`load_one`、`load_many` 和 `load_each` 的错误放在 `LoadError` 中，因为加载也可能在加载器没有给出结果时就结束。解析函数中的 `?` 照常可用。写明错误类型或对它进行匹配的代码需要修改：

以前：

```rust,ignore
match loader.load_one(id).await {
    Ok(name) => Ok(name),
    Err(MyError::Offline) => Ok(None),
    Err(err) => Err(err.into()),
}
```

现在：

```rust
# extern crate graphql_turbo;
# use std::fmt;
# use graphql_turbo::{Result, dataloader::{DataLoader, Loader}};
# #[derive(Debug, Clone)]
# enum MyError { Offline, Broken }
# impl fmt::Display for MyError {
#     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("no users") }
# }
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = MyError;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, MyError> { Ok(vec![None; ids.len()]) }
# }
use graphql_turbo::dataloader::LoadError;

async fn name(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    match loader.load_one(id).await {
        Ok(name) => Ok(name),
        Err(LoadError::Loader(MyError::Offline)) => Ok(None),
        Err(err) => Err(err.into()),
    }
}
```

`LoadError` 本身没有文字，所以没有实现 `Display` 和 `std::error::Error`。输出该错误，或把它放进 `Box<dyn std::error::Error>` 的代码要先进行匹配：

以前：

```rust,ignore
if let Err(err) = loader.load_one(id).await {
    eprintln!("{err}");
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::dataloader::LoadError;

fn text(err: LoadError<std::io::Error>) -> String {
    match err {
        LoadError::Loader(err) => err.to_string(),
        LoadError::NotLoaded => "The load ended without a result".to_string(),
    }
}
```

直接返回 `load_one` 结果的函数需要 `Ok` 和 `?`。两个错误类型不再相同，即使加载器使用的是 `graphql_turbo::Error`；只有 `?` 会转换：

以前：

```rust,ignore
async fn user(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    loader.load_one(id).await
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Error, Result, dataloader::{DataLoader, Loader}};
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Error;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>> { Ok(vec![None; ids.len()]) }
# }
async fn user(loader: &DataLoader<UserLoader>, id: u64) -> Result<Option<String>> {
    Ok(loader.load_one(id).await?)
}
```

从 7.x 迁移时，`DataLoader::new` 还需要一个定时器，并以任务生成器代替函数。特性 `tokio` 提供了 tokio 所用的两者：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::convert::Infallible;
# use graphql_turbo::dataloader::*;
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
use graphql_turbo::runtime::{TokioSpawner, TokioTimer};

// Before: DataLoader::new(UserLoader, tokio::spawn)
let loader = DataLoader::new(UserLoader, TokioSpawner::current(), TokioTimer::default());
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

### DataLoader 的缓存

`HashMapCache` 对每种键最多保存 10,000 个条目，超过之后会丢弃一段时间内没有使用的条目。以前没有限制。需要保存更多条目的加载器可以指定数量：

以前：

```rust,ignore
let cache = HashMapCache::default();
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::dataloader::*;
let cache = HashMapCache::default().max_entries(1_000_000);
```

### DataLoader 的值

`Loader::load` 按键的顺序为每个键返回一个值，没有值的键返回 `None`。以前返回的是映射。本库直接按位置取得每个值，不再查找。

由键直接得出值的加载器按顺序返回即可。从数据库或其他服务读取数据的加载器得到的行顺序不定，可以把它们连同键交给 `in_order`：

以前：

```rust,ignore
impl Loader<u64> for UserLoader {
    type Value = User;
    type Error = StoreError;

    async fn load(&self, ids: &[u64]) -> Result<HashMap<u64, User>, StoreError> {
        // SELECT id, name FROM users WHERE id = ANY ($1)
        let users = self.store.users(ids).await?;
        Ok(users.into_iter().map(|user| (user.id, user)).collect())
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::{dataloader::{DataLoader, Loader}, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Debug, PartialEq)]
# struct User { id: u64 }
# #[derive(Clone, Debug, PartialEq)]
# struct StoreError;
# struct Store;
# impl Store {
#     async fn users(&self, ids: &[u64]) -> Result<Vec<User>, StoreError> {
#         Ok(ids.iter().rev().filter(|id| **id != 7).map(|id| User { id: *id }).collect())
#     }
# }
# struct UserLoader { store: Store }
use graphql_turbo::dataloader::in_order;

impl Loader<u64> for UserLoader {
    type Value = User;
    type Error = StoreError;

    async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, StoreError> {
        // SELECT id, name FROM users WHERE id = ANY ($1)
        let users = self.store.users(ids).await?;
        Ok(in_order(ids, users.into_iter().map(|user| (user.id, user))))
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let loader = DataLoader::new(UserLoader { store: Store }, TokioSpawner::current(), TokioTimer::default());
# let users = loader.load_each([3, 7, 1].map(Some)).await;
# assert_eq!(users, Ok(vec![Some(User { id: 3 }), None, Some(User { id: 1 })]));
# }
```

已经有映射的加载器可以直接传入：`in_order(keys, map)`。如果 `load` 返回的值的数量与键的数量不同，所有等待它的调用都得到 `LoadError::NotLoaded`；启用 `tracing` 特性时，日志会指出是哪个加载器。

如果函数体生成映射，并在多处用 `?` 或 `return` 返回，可以把它原样放进一个块中。对于用宏生成多个加载器的代码，只需修改一处：

以前：

```rust,ignore
async fn load(&self, ids: &[u64]) -> Result<HashMap<u64, User>, StoreError> {
    let mut users = HashMap::new();
    for page in ids.chunks(1000) {
        users.extend(self.store.users(page).await?);
    }
    Ok(users)
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::collections::HashMap;
# use graphql_turbo::{dataloader::{DataLoader, Loader, in_order}, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Debug, PartialEq)]
# struct User { id: u64 }
# #[derive(Clone, Debug, PartialEq)]
# struct StoreError;
# struct Store;
# impl Store {
#     async fn users(&self, ids: &[u64]) -> Result<Vec<(u64, User)>, StoreError> {
#         Ok(ids.iter().rev().filter(|id| **id != 7).map(|id| (*id, User { id: *id })).collect())
#     }
# }
# struct UserLoader { store: Store }
# impl Loader<u64> for UserLoader {
#     type Value = User;
#     type Error = StoreError;
async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, StoreError> {
    let users: Result<HashMap<u64, User>, StoreError> = async {
        let mut users = HashMap::new();
        for page in ids.chunks(1000) {
            users.extend(self.store.users(page).await?);
        }
        Ok(users)
    }
    .await;
    Ok(in_order(ids, users?))
}
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let loader = DataLoader::new(UserLoader { store: Store }, TokioSpawner::current(), TokioTimer::default());
# let users = loader.load_each([3, 7, 1].map(Some)).await;
# assert_eq!(users, Ok(vec![Some(User { id: 3 }), None, Some(User { id: 1 })]));
# }
```

`load_many` 和 `get_cached_values` 返回 `graphql_turbo::hash::HashMap`，即使用本库哈希函数的标准库映射。写明该类型的代码需要修改；必须使用标准库默认映射的代码可以重新收集。`load_each` 按键的顺序返回值，不使用映射：

以前：

```rust,ignore
let users: std::collections::HashMap<u64, User> = loader.load_many(ids).await?;
```

现在：

```rust
# extern crate graphql_turbo;
# use std::convert::Infallible;
# use graphql_turbo::dataloader::{DataLoader, LoadError, Loader};
# #[derive(Clone)]
# struct User;
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = User;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<User>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# async fn load(loader: &DataLoader<UserLoader>, ids: Vec<u64>) -> Result<(), LoadError<Infallible>> {
let users: graphql_turbo::hash::HashMap<u64, User> = loader.load_many(ids).await?;
# Ok(())
# }
```

### DataLoader 的延迟

在请求中，加载器不再等待一毫秒。所有已有字段的解析函数请求键之后，它就立即加载，因此三层的查询会少用三毫秒。如果解析函数在加载之前等待了其他内容，即使不到一毫秒，它的键现在也在后面的批次中；碰巧同时运行的请求各有自己的批次。解析函数不能阻塞线程来等待加载器（例如在其中调用 `block_on`）：这样请求的轮询永远不会结束，也就不会加载任何内容。设置延迟并使用多线程运行时，仍然可以这样做。如果批次因此变多，可以设置以前的默认延迟：

以前：

```rust,ignore
let loader = DataLoader::new(UserLoader, tokio::spawn);
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::convert::Infallible;
# use graphql_turbo::{dataloader::*, runtime::{TokioSpawner, TokioTimer}};
# struct UserLoader;
# impl Loader<u64> for UserLoader {
#     type Value = String;
#     type Error = Infallible;
#     async fn load(&self, ids: &[u64]) -> Result<Vec<Option<String>>, Infallible> { Ok(vec![None; ids.len()]) }
# }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
use std::time::Duration;

let loader = DataLoader::new(UserLoader, TokioSpawner::current(), TokioTimer::default())
    .delay(Duration::from_millis(1));
# assert_eq!(loader.load_one(1).await, Ok(None));
# }
```

在请求之外，例如单独的任务中，默认值仍然是一毫秒。

如果加载器已经调用了 `.delay(Duration::from_millis(1))`（以前的默认值），每个批次仍然会等待这么久。删除该调用即可不再等待。

### DataLoader 的键

`Loader::load` 得到的每个键只出现一次，按首次请求的顺序排列。以前的顺序是随机的。加载器发生 panic 时，所有等待它的调用都得到 `LoadError::NotLoaded`，panic 不会传到解析函数中。

曾经自行排序键的 `load` 不再需要这一步：

以前：

```rust,ignore
async fn load(&self, keys: &[u64]) -> Result<HashMap<u64, String>, Infallible> {
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    /* .. */
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::{convert::Infallible, sync::{Arc, Mutex}};
# use graphql_turbo::{dataloader::*, runtime::{TokioSpawner, TokioTimer}};
# #[derive(Clone, Default)]
# struct Names(Arc<Mutex<Vec<u64>>>);
impl Loader<u64> for Names {
    type Value = String;
    type Error = Infallible;

    async fn load(&self, keys: &[u64]) -> Result<Vec<Option<String>>, Infallible> {
#         self.0.lock().unwrap().extend(keys);
        Ok(keys.iter().map(|key| Some(format!("user {key}"))).collect())
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let names = Names::default();
# let loader = DataLoader::new(names.clone(), TokioSpawner::current(), TokioTimer::default());
loader.load_many([3, 1, 3, 2]).await.unwrap();
# let asked = names.0.lock().unwrap().clone();
assert_eq!(asked, [3, 1, 2]);
# }
```

### 无法读取的请求

`ParseRequestError` 和 `MultipartError` 为每种原因提供一个变体，并标有 `#[non_exhaustive]`。

| 以前 | 现在 |
| --- | --- |
| `InvalidMultipart(multer::Error)` | `InvalidMultipart(MultipartError)` |
| `MissingFiles` | `MissingFile(name)` |
| 文件过大时的 `PayloadTooLarge` | `PayloadTooLarge(limit)` |
| 文件过多时的 `PayloadTooLarge` | `TooManyFiles(limit)` |
| 不是 GraphQL 请求的 JSON 得到的 `InvalidRequest` | `NotARequest` |

axum 提取器的拒绝类型包含了响应的状态码、响应头和响应体。你自己的拒绝类型由它创建：

以前：

```rust,ignore
impl From<ParseRequestError> for MyRejection {
    fn from(err: ParseRequestError) -> Self {
        MyRejection(StatusCode::BAD_REQUEST, err.to_string())
    }
}

async fn graphql(request: GraphQLRequest<MyRejection>) { /* .. */ }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
use axum::response::{IntoResponse, Response};
use graphql_turbo::http::RequestRefusal;
use graphql_turbo_axum::{GraphQLRequest, GraphQLResponse};

struct MyRejection(RequestRefusal);

impl From<RequestRefusal> for MyRejection {
    fn from(refusal: RequestRefusal) -> Self {
        MyRejection(refusal)
    }
}

impl IntoResponse for MyRejection {
    fn into_response(self) -> Response {
        // The status, the headers and the code of the refusal are kept.
        GraphQLResponse::from(self.0.to_response()).into_response()
    }
}

async fn graphql(request: GraphQLRequest<MyRejection>) { /* .. */ }
# axum::Router::<()>::new().route("/", axum::routing::post(graphql));
```

`http::RequestRefusal` 有字段 `error`，`to_response` 给出相应的 GraphQL 响应。

你自己编写的集成要用请求方法和请求头调用 `http::check_request`，向 `http::receive_body` 和 `http::receive_batch_body` 传入 `http::RequestOptions` 而不是 `http::MultipartOptions`，并通过 `http::response_format` 得到内容类型。

以前：

```rust,ignore
let request = receive_batch_body(content_type, body, MultipartOptions::default().max_file_size(1024)).await;
if matches!(request, Err(ParseRequestError::PayloadTooLarge)) { /* .. */ }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{
    ParseRequestError,
    http::{MultipartOptions, RequestOptions, receive_batch_body},
};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let options = RequestOptions::default()
    .max_json_size(1024)
    .multipart(MultipartOptions::default().max_file_size(1024));
let body = format!("{{\"query\":\"{}\"}}", " ".repeat(2000));
let err = receive_batch_body(Some("application/json"), body.as_bytes(), options).await.unwrap_err();
assert!(matches!(err, ParseRequestError::PayloadTooLarge(1024)));
assert_eq!(err.http_status(), 413);
# }
```

## 校验器

### 宏会拒绝什么

什么都不拒绝或拒绝一切的校验器是编译错误：`minimum = 5, maximum = 3`、`multiple_of = 0`，或没有成员校验器的 `list`。用在它无法校验的类型上也是编译错误。

以前：

```rust,ignore
async fn page(&self, #[graphql(validator(minimum = 100, maximum = 1))] size: i32) -> i32 { size }
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query {
async fn page(&self, #[graphql(validator(minimum = 1, maximum = 100))] size: i32) -> i32 { size }
# }
```

### 你自己的数字类型

`minimum`、`maximum` 和 `multiple_of` 接受实现了 `validators::Number` 的类型，不再接受实现了 `num-traits` 的 `AsPrimitive` 的类型：

以前：

```rust,ignore
#[derive(NewType, Clone, Copy)]
struct Percent(i32);

impl AsPrimitive<f64> for Percent {
    fn as_(self) -> f64 { self.0.into() }
}
```

现在：

```rust
# extern crate graphql_turbo;
# use std::fmt;
use graphql_turbo::{*, validators::{Num, Number}};

#[derive(NewType)]
struct Percent(i32);

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{}", self.0) }
}

impl Number for Percent {
    fn number(&self) -> Num<'_> { Num::Int(self.0.into()) }
}

# struct Query;
#[Object]
impl Query {
    async fn fade(&self, #[graphql(validator(maximum = 100))] to: Percent) -> i32 { to.0 }
}
```

### 校验器按数值本身比较

`minimum`、`maximum` 和 `multiple_of` 以前先把值转换为限制的类型，因此放过了一些不允许的值。现在 `maximum = 1` 拒绝 `1.9`，`maximum = 10` 拒绝 `18446744073709551615`，`multiple_of = 2` 拒绝 `4.5`。这三者都拒绝非有限的数。

如果某条规则曾借此放过这样的数字，例如 `maximum = 1` 放过 1.9，就要写明真正的限制：

以前：

```rust,ignore
async fn zoom(&self, #[graphql(validator(maximum = 1))] by: f64) -> f64 { by }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn zoom(&self, #[graphql(validator(maximum = 1))] by: f64) -> f64 { by }
    async fn scale(&self, #[graphql(validator(maximum = 1.9))] by: f64) -> f64 { by }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute("{ zoom(by: 1.9) }").await.is_err());
assert!(schema.execute("{ scale(by: 1.9) }").await.is_ok());
# }
```

### 正则表达式的模式

与以前一样，`regex` 的模式会在值的任意位置中查找。无效的模式以前会拒绝所有值，现在是 `finish` 的 `SchemaError::InvalidPattern`。函数 `validators::regex` 接受只编译一次的 `Pattern`，而不是文本：

以前：

```rust,ignore
fn check(name: &String) -> Result<(), InputValueError<String>> {
    validators::regex(name, "^[a-z]+$")
}
```

现在：

```rust
# extern crate graphql_turbo;
use std::sync::LazyLock;

use graphql_turbo::{InputValueError, validators::{self, Pattern}};

static NAME: LazyLock<Pattern> = LazyLock::new(|| Pattern::compile("^[a-z]+$").unwrap());

fn check(name: &String) -> Result<(), InputValueError<String>> {
    validators::regex(name, &NAME)
}
assert!(check(&"ada".to_string()).is_ok());
assert!(check(&"Ada 1".to_string()).is_err());
```

### 秘密字符串

不写属性 `secret`，`SecretString` 也是秘密的。以前在它上面使用 `custom` 校验器无法编译。现在校验器收到的是 `SecretString` 本身，所以检查可以移出解析函数：

以前：

```rust,ignore
async fn login(&self, #[graphql(secret)] password: SecretString) -> Result<bool> {
    if password.expose_secret().len() < 12 {
        return Err("too short".into());
    }
    Ok(true)
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate secrecy;
# use graphql_turbo::*;
use secrecy::{ExposeSecret, SecretString};

fn strong(password: &SecretString) -> Result<(), &'static str> {
    if password.expose_secret().len() < 12 { Err("too short") } else { Ok(()) }
}

# struct Query;
#[Object]
impl Query {
    async fn login(&self, #[graphql(validator(custom = "strong"))] password: SecretString) -> bool { true }
}
```

## 枚举、输入对象和类型

### 枚举的成员

`EnumType` 用顺序一致的两张表 `NAMES` 和 `VALUES` 代替了 `items`：

以前：

```rust,ignore
for item in Episode::items() {
    println!("{} = {:?}", item.name, item.value);
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Enum, resolver_utils::EnumType};

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
enum Episode { NewHope, Empire }

for (name, value) in Episode::NAMES.iter().zip(Episode::VALUES) {
    println!("{name} = {value:?}");
}
assert_eq!(Episode::NAMES, ["NEW_HOPE", "EMPIRE"]);
assert_eq!(EnumType::name(Episode::Empire), "EMPIRE");
```

### 用于输入的属性

`SimpleObject` 字段上的 `validator`、`default`、`default_with`、`process_with` 和 `secret` 以前不起作用。现在它们是编译错误，除非该类型同时是 `InputObject`：

以前：

```rust,ignore
#[derive(SimpleObject)]
struct User {
    #[graphql(validator(max_length = 40))]
    name: String,
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User {
    name: String,
}

#[derive(InputObject)]
struct NewUser {
    #[graphql(validator(max_length = 40))]
    name: String,
}
```

在实体解析函数的参数上，它们现在会起作用；`process_with` 在指令的参数上也是如此。以前它们在那里被忽略。

下列属性以前同样不起作用，现在是编译错误，请删除它们：

- `SimpleObject` 上的 `rename_args`，因为它没有参数。
- 不同时是输入对象的类型上的 `input_name`。
- 不同时是 `SimpleObject` 的 `InputObject` 上的 `getters`、`complex` 和 `shareable`，以及其字段上的 `skip_output` 和 `shareable`。
- 不是 `entity` 的方法的参数上的 `key`。
- 缺少 `name` 或 `into` 的 `derived`。
- `entity` 解析函数用不到的属性，因为它不在模式中：方法上的 `name`、`visible`、`deprecation`、`cache_control`、`complexity`、`tag` 等，以及其参数上的 `default`、`desc`、`visible` 等。`guard` 以及参数上的 `key`、`name`、`validator`、`process_with` 和 `secret` 仍然有效。

另外两个以前不起作用，现在会起作用，升级前请检查它们：`MergedObject` 上的 `cache_control` 会计入包含该对象的响应的 `Cache-Control`；`OneofObject` 的 `concrete` 中的 `input_name` 是该类型在模式中的名称。

类型没有 `#[graphql(complex)]` 的 `ComplexObject` 现在也是错误，因为它的解析函数以前不在模式中：请加上 `complex`，或删除该 impl。`OneofObject` 变体中的 `Option` 同样是错误，因为该字段从不为空：请直接写类型，不用 `Option`。 `InputObject` 的字段也不能是引用，例如 `&'static str`，即使你为该引用实现了 `InputType` 也不行：请使用 `String`、`Vec` 或类型本身。

### 手写的类型

这一节只涉及不用宏而自己实现库的 trait 的代码。

`OutputType` 只描述类型，值的内容由新的 trait `Output` 给出。

以前：

```rust,ignore
impl OutputType for Celsius {
    fn type_name() -> Cow<'static, str> { Cow::Borrowed("Float") }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        <f64 as OutputType>::create_type_info(registry)
    }

    async fn resolve(&self, _ctx: &ContextSelectionSet<'_>, _field: &Positioned<Field>) -> ServerResult<Value> {
        Ok(Value::from(self.0))
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
use std::borrow::Cow;

use graphql_turbo::{
    OutputType, registry,
    resolver_utils::{Output, View},
};

struct Celsius(f64);

impl Output for Celsius {
    fn view(&self) -> View<'_> {
        View::float(self.0)
    }
}

impl OutputType for Celsius {
    fn type_name() -> Cow<'static, str> {
        <f64 as OutputType>::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <f64 as OutputType>::create_type_info(registry)
    }
}
```

| 以前 | 现在 |
| --- | --- |
| `OutputType::resolve` | `Output::view` |
| `create_type_info` 返回 `String` | 返回 `registry::Text` |
| `impl ContainerType` | 使用宏或[动态模式](https://docs.rs/graphql-turbo/2.0.0/graphql_turbo/dynamic/index.html)。它不能手工实现 |
| `resolver_utils::resolve_container`、`resolve_container_serial`、`resolve_list`、`resolve_simple_field_value` | 已移除。返回 `View` |
| `SubscriptionType::create_field_stream` | `subscribe` |
| `InputType::to_value` 返回 `Value` | 返回 `Result<Value>`。`ScalarType::to_value` 不变 |
| 带有 `#[TypeDirective]` 的函数的 `apply` 返回指令 | 返回 `Result`，`#[graphql(directive = ..)]` 可以直接使用 |
| `InputType::federation_fields`、`OutputType::introspection_type_name` | 已移除。库不需要它们 |

手写的 `InputType` 的 `to_value` 返回 `Result`，调用类型系统指令的函数也一样：

以前：

```rust,ignore
let zone: MetaDirectiveInvocation = cost::apply(5);
let value: Value = InputType::to_value(&5);
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
#[TypeDirective(location = "FieldDefinition")]
fn cost(weight: i32) {}

let used = cost::apply(5)?;
let value: Value = InputType::to_value(&5)?;
assert_eq!(value, Value::from(5));
# Ok::<_, Error>(())
```

### 游标连接

`Connection` 和 `Edge` 不再有 `edges()`、`page_info()` 之类读取字段的方法。请直接读取 `Connection` 的字段 `edges`、`has_previous_page` 和 `has_next_page`，以及 `Edge` 的字段 `cursor` 和 `node`。`Edge::new`、`Connection::new` 和函数 `query` 的参数不变。

无法写出的游标是其字段的错误，所以你自己的游标类型要返回 `Result`：

以前：

```rust,ignore
impl CursorType for Position {
    type Error = ParseIntError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> { s.parse().map(Position) }

    fn encode_cursor(&self) -> String { self.0.to_string() }
}

let first = connection.edges().first().map(|edge| edge.cursor());
```

现在：

```rust
# extern crate graphql_turbo;
# use std::num::ParseIntError;
use graphql_turbo::connection::{Connection, CursorType, Edge};

struct Position(usize);

impl CursorType for Position {
    type Error = ParseIntError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> { s.parse().map(Position) }

    fn encode_cursor(&self) -> graphql_turbo::Result<String> { Ok(self.0.to_string()) }
}

let mut connection = Connection::<Position, i32>::new(false, false);
connection.edges.push(Edge::new(Position(5), 1));
let first = connection.edges.first().map(|edge| edge.cursor.0);
assert_eq!(first, Some(5));
```

连接的类型现在有描述，导出的 SDL 会因此变化。`ConnectionNameType::description` 和 `EdgeNameType::description` 可以[设置或去掉它](cursor_connections.md#名称描述和字段)。

`CursorType::write_cursor` 是新增的，可以不实现。它把文本直接写入响应，不必为每条边创建 `String`。

### 映射

`Value::Object`、`Extensions` 和库的其他映射使用库自己的哈希类型。别名在模块 `hash` 中。由于 `new` 只适用于标准库的哈希类型，请用 `default` 创建映射：

以前：

```rust,ignore
let mut object = async_graphql::indexmap::IndexMap::new();
object.insert(Name::new("a"), Value::from(1));
let value = Value::Object(object);
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Name, Value, value};
let mut object = graphql_turbo::hash::IndexMap::default();
object.insert(Name::new("a"), Value::from(1));
let value = Value::Object(object);
assert_eq!(value, value!({ "a": 1 }));
```

`.collect()` 和宏 `value!` 不需要修改。

`ExecutableDocument` 的 `fragments` 也是这样的映射，以前是 `HashMap`。它们按文档中的顺序排列：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    Name, Positioned,
    hash::IndexMap,
    parser::{parse_query, types::FragmentDefinition},
};

fn names(fragments: &IndexMap<Name, Positioned<FragmentDefinition>>) -> Vec<&str> {
    fragments.keys().map(Name::as_str).collect()
}

let document = parse_query("{ ...B ...A } fragment B on Query { b } fragment A on Query { a }").unwrap();
assert_eq!(names(&document.fragments), ["B", "A"]);
```

### JSON 类型

`Number` 是本库的类型，不再是 serde_json 的类型；JSON 错误是 `graphql_turbo::json::Error`。

| 以前 | 现在 |
| --- | --- |
| `on_connection_init` 和 `on_ping` 中的 `serde_json::Value` | `graphql_turbo::Value`。用 `from_value` 把它读成你的类型 |
| `Variables::from_json(json)` | 需要特性 `serde_json`。否则使用 `Variables::from_value(value)` |
| `Value::from_json`、`Value::into_json`、类型为 `serde_json::Value` 的字段 | 需要特性 `serde_json`。否则字段使用 `Json<Value>` |
| 包 `graphql-turbo-value` 的 `ConstValue::into_value(value)` | 返回 `Result` |
| `if let Value::Object(map) = &response.data` | 响应的数据是 JSON 文本，即 `Value::Rendered`。使用 `if let Value::Object(map) = response.data.into_tree()?`。与 `value!` 的比较和以前一样 |
| 带有 `serde_json::Error` 的 `ParseRequestError::InvalidRequest` | 带有 `json::Error`，它有 `line` 和 `column`，不含请求的内容 |

WebSocket 的回调：

```rust
# extern crate graphql_turbo;
# extern crate serde;
# use serde::Deserialize;
use graphql_turbo::{Data, Error, Result, Value, from_value};

#[derive(Deserialize)]
struct Payload {
    token: String,
}

async fn on_connection_init(payload: Value) -> Result<Data> {
    let payload: Payload = from_value(payload).map_err(|_| Error::new("A token is required"))?;
    let mut data = Data::default();
    data.insert(payload.token);
    Ok(data)
}
```

以前：

```rust,ignore
async fn on_connection_init(payload: serde_json::Value) -> Result<Data> {
    let payload: Payload = serde_json::from_value(payload)?;
    /* .. */
}

let text = serde_json::to_string(&response)?;
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# let response = schema.execute("{ value }").await;
// The engine of the features. A float without a value is an error and not `null`.
let text = json::to_string(&response).unwrap();
assert_eq!(text, r#"{"data":{"value":1}}"#);
assert!(json::to_string(&f64::NAN).is_err());
# }
```

## 参数、解析函数和扩展

### 直接调用解析函数

`#[Object]` 和 `#[ComplexObject]` 以前会把返回 `T` 的 `async fn` 改成返回 `Result<T>`，在你自己的代码调用它时就会看到。现在它保持你写的类型：

以前：

```rust,ignore
#[Object]
impl Query {
    async fn total(&self, ctx: &Context<'_>) -> i32 { 3 }

    async fn double(&self, ctx: &Context<'_>) -> Result<i32> {
        Ok(self.total(ctx).await? * 2)
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn total(&self, ctx: &Context<'_>) -> i32 { 3 }

    async fn double(&self, ctx: &Context<'_>) -> Result<i32> {
        Ok(self.total(ctx).await * 2)
    }
}
```

从这样的调用中去掉一个 `?` 或 `.unwrap()`。本身返回 `Result` 的解析函数调用方式不变。

没有任何等待的解析函数现在在被调用时就会执行，返回一个已经就绪的 future。以前它在 future 被等待时才执行。

### 上传

上传的文件可以多次读取，也可以由多个读取者读取：

以前：

```rust,ignore
async fn add(&self, ctx: &Context<'_>, file: Upload) -> Result<u64> {
    let upload: std::io::Result<UploadValue> = file.value(ctx);
    let upload = upload?;
    let copy = upload.try_clone()?;
    Ok(copy.size()?)
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Mutation;
# #[Object]
# impl Mutation {
async fn add(&self, ctx: &Context<'_>, file: Upload) -> Result<Long> {
    let upload: Result<UploadValue, UploadError> = file.value(ctx);
    let upload = upload?;
    let copy = upload.clone();
    Ok(Long(copy.size().try_into()?))
}
# }
```

`UploadError` 实现了 `Display` 和 `std::error::Error`，解析函数中的 `?` 会保留它的错误码。

启用 `tempfile` 时，`UploadValue::content` 是 `UploadFile`，而不再是 `std::fs::File`。它实现了 `Read` 和 `Seek`，`UploadFile::new` 可以从 `File` 创建它。`Request::uploads` 保存的是 `Arc<UploadValue>`。

### 扩展和指令

`Extension` 和 `CustomDirective` 的钩子是返回 `BoxFuture` 的普通函数。去掉 `#[async_trait]`，给钩子加上生命周期 `'a`，并把函数体放进 `Box::pin(async move { .. })`。

以前：

```rust,ignore
#[async_trait::async_trait]
impl Extension for Timing {
    async fn request(&self, ctx: &ExtensionContext<'_>, next: NextRequest<'_>) -> Response {
        let start = Instant::now();
        let response = next.run(ctx).await;
        println!("{:?}", start.elapsed());
        response
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
# use std::{sync::Arc, time::Instant};
# use graphql_turbo::*;
use graphql_turbo::extensions::*;
# struct Timing;

impl Extension for Timing {
    fn request<'a>(&'a self, ctx: &'a ExtensionContext<'_>, next: NextRequest<'a>) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let start = Instant::now();
            let response = next.run(ctx).await;
            println!("{:?}", start.elapsed());
            response
        })
    }
}
```

其他钩子：

```rust
# extern crate graphql_turbo;
# use std::sync::Arc;
# use graphql_turbo::*;
# use graphql_turbo::extensions::*;
# use graphql_turbo::parser::types::ExecutableDocument;
# struct MyExtension;
# impl Extension for MyExtension {
fn prepare_request<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    request: Request,
    next: NextPrepareRequest<'a>,
) -> BoxFuture<'a, ServerResult<Request>> {
    Box::pin(async move { next.run(ctx, request).await })
}

// The document is in an `Arc`.
fn parse_query<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    query: &'a str,
    variables: &'a Variables,
    next: NextParseQuery<'a>,
) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
    Box::pin(async move { next.run(ctx, query, variables).await })
}

fn validation<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    next: NextValidation<'a>,
) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
    Box::pin(async move { next.run(ctx).await })
}

fn execute<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    operation_name: Option<&'a str>,
    next: NextExecute<'a>,
) -> BoxFuture<'a, Response> {
    Box::pin(async move { next.run(ctx, operation_name).await })
}

fn resolve<'a>(
    &'a self,
    ctx: &'a ExtensionContext<'_>,
    info: ResolveInfo<'a>,
    next: NextResolve<'a>,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    Box::pin(async move { next.run(ctx, info).await })
}
# }
```

`subscribe` 本来就不是异步函数，保持不变。`CustomDirective` 的改法相同：

以前：

```rust,ignore
#[async_trait::async_trait]
impl CustomDirective for Upper {
    async fn resolve_field(&self, ctx: &Context<'_>, resolve: ResolveFut<'_>) -> ServerResult<Option<Value>> {
        resolve.await
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Upper;
impl CustomDirective for Upper {
    fn resolve_field<'a>(&'a self, ctx: &'a Context<'_>, resolve: ResolveFut<'a>) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { resolve.await })
    }
}
```

修改扩展时，还要检查两点：

- 对递归、指令和别名的限制从 `parse_query` 移到了 `validation`。在 `validation` 中不调用 `next` 就给出结果的扩展会跳过这些限制。
- 用下文的 `ServerError::coded` 返回拒绝，让客户端能把它和其他错误区分开。

## 不会报错的变化

这些变化没有任何编译提示。“影响”一列说明差异出现在哪里。

| 变化 | 影响 | 处理 |
| --- | --- | --- |
| [`Int` 是 32 位](#int-是-32-位) | 客户端，以及含有更大数字的数据 | 为更大的数字使用 `Long` 这样的标量，或把宽度设为 64 |
| [变量按类型检查](#变量按类型检查) | 对 `ID!` 声明 `$id: String` 的客户端 | 改正文档 |
| [`@skip` 和 `@include` 的 null 是错误](#skip-和-include-的-null) | 为开关发送 null 的客户端 | 省略该变量，或发送 `false` |
| [更多文档会被拒绝](#更多文档会被拒绝) | 使用无效文档的客户端 | 用新服务器检验保存的文档 |
| [错误不影响对象的其余部分](#可空字段中的错误) | 期待 `data: null` 的客户端 | 同时读取 `errors` 和 `data` |
| [被拒绝的请求没有 `data`](#被拒绝的请求没有-data) | 把 `data` 与 `null` 比较的客户端 | 同时读取 `errors` |
| [被拒绝的请求状态码为 400 或 422](#http-状态码和内容类型) | 期待 200 的客户端和监控 | 对任何状态码都读取响应体，或设置 `legacy_status` |
| [上传和 `GET` 需要请求头](#上传和-get-需要请求头) | 上传文件的客户端、指向 `GET` 查询的链接 | 发送 `x-graphql-turbo-preflight` |
| [日期和其他标量只有一种格式](#日期只有一种格式) | 以其他格式发送日期、UUID、时长或字节的客户端 | 发送标量规定的格式 |
| [超出范围的日期是错误](#超出范围的日期) | 用日期表示“永不”的数据 | 返回 `null` |
| [错误按查询的顺序排列](#错误的顺序) | 比较错误的测试 | 无需处理 |
| [限制有默认值](#限制) | 超过 256 MiB 的上传、超过 16 MiB 的请求 | 设置 `RequestOptions` |
| [拒绝编码过的请求体](#编码过的请求体) | 压缩请求的客户端 | 在前面加上解压层 |
| [每个错误都有错误码](#错误码) | 匹配错误消息的客户端 | 匹配 `extensions.code` |
| [持久化查询以错误码回应](#持久化查询) | 发送服务器不认识的哈希的客户端 | 使用 Apollo 协议的客户端无需处理 |
| [WebSocket 以协议的关闭码关闭](#websocket) | 检查关闭码的客户端 | 在 3 秒内发送 `connection_init` |
| [HTTP 订阅的每个部分都有 `payload`](integrations_to_axum.md#订阅) | 自己读取 `multipart/mixed` 的客户端 | 从 `payload` 读取结果 |
| [更多守卫会被执行](#守卫) | 类型和字段都有守卫的情况、联邦和扁平化的对象 | 检查这些守卫，或添加 `skip_object_guard` |
| [限制只计算要执行的操作](#查询的限制) | 含有多个操作的文档 | 无需处理 |
| [查询和响应有限制](#查询的限制) | 使用很深的内省查询的工具、超过 64 MiB 的响应、很长的输入列表 | 设置 `SchemaBuilder` 的限制 |
| [加载器不再等待一段时间](#dataloader-的延迟) | 在加载之前等待的解析函数，以及解析函数中的 `block_on` | 设置延迟 |
| [`HashMapCache` 有上限](#dataloader-的缓存) | 保存超过 10,000 个条目的加载器 | 设置 `max_entries` |
| [span 不含个人数据](#tracing-扩展) | 从 `Tracing` 或 `OpenTelemetry` 读取文档或消息的监控 | 重新开启，或使用错误码 |
| [actix-web 的 `GraphQL` 会回答批量请求](#actix-web-的批量请求) | 依赖其拒绝批量请求的服务器 | `allow_batch(false)` |
| [`Cache-Control` 更严格](#cache-control) | 缓存 | 为每个可以缓存的字段设置最大时间 |
| [流中的错误会结束订阅](#订阅) | 在 `Err` 之后继续的订阅 | 将失败作为值返回 |
| [新的游标位数更多](#游标) | `DateTime` 游标 | 无需处理 |
| [模式会被检查](#模式会被检查) | 服务器启动 | 在测试中构建模式 |
| [导出的 SDL 不同](#sdl-和内省) | 模式文件及其检查 | 导出一次并提交 |

### 被拒绝的请求没有 data

在执行前被拒绝的请求，其响应中没有 `data`。以前是 `null`；现在 `null` 只表示某个字段的错误使全部数据失效。读取 `data === null` 的客户端也要读取 `errors`。在扩展中用 `Response::from_request_errors` 创建这样的响应，用 `is_request_error` 识别它。

以前：

```rust,ignore
let refused = response.data == Value::Null && !response.errors.is_empty();
let response = Response { errors: vec![err], ..Default::default() };
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ nothing }").await;
assert!(response.is_request_error());
assert!(!json::to_string(&response).unwrap().contains("\"data\""));

let err = ServerError::coded(ErrorCode::BadUserInput, "Not now", None);
let response = Response::from_request_errors(vec![err]);
assert!(response.is_request_error());
# }
```

### 变量按类型检查

请求的每个变量在执行之前都会按操作声明的类型检查，无论它是否被使用。声明的类型还必须适合使用该变量的位置。

| 文档或变量 | 现在 |
| --- | --- |
| `query ($id: String!) { user(id: $id) { name } }`，而参数是 `user(id: ID!)` | 拒绝。声明为 `$id: ID!` |
| `query ($n: Int) { item(n: $n) { name } }`，而参数是 `item(n: Int!)` | 拒绝，除非参数有默认值。声明为 `$n: Int!` |
| `query ($ids: [ID!]) { users(ids: $ids) { name } }`，而参数是 `users(ids: [ID!]!)` | 拒绝。声明为 `[ID!]!` |
| `$n: Int!` 的值为 `{"n": "5"}` | 拒绝 |
| `$on: Date!` 的值为 `{"on": "2024-02-30"}`，或任何标量拒绝的值 | 拒绝。以前是使用它的字段的错误 |
| `$n: Int!` 没有值 | 拒绝，即使使用它的参数可以为空 |
| `$n: Int` 没有值，而参数有默认值 | 参数取默认值。以前是 null，或被拒绝 |

声明错误的错误码是 `GRAPHQL_VALIDATION_FAILED`，值错误的错误码是 `BAD_USER_INPUT`。变量值的错误在扩展中带有 `variable` 和指向错误部分的 `path`。

写在文档中的值也这样检查。在你自己的标量中，`ScalarType::check` 取代了 `is_valid`。它在 `InputValueError` 中返回原因，不实现时调用 `parse`，所以大多数标量只需去掉 `is_valid`。`dynamic::Scalar::validator` 的函数同样返回带有原因的 `Result`。

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn user(&self, id: ID) -> String { id.0 }
    async fn page(&self, #[graphql(default = 20)] size: i32) -> i32 { size }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let run = |document: &str, variables: Value| {
    schema.execute(Request::new(document).variables(Variables::from_value(variables)))
};
assert!(run("query ($id: String!) { user(id: $id) }", value!({ "id": "a" })).await.is_err());
assert!(run("query ($id: ID!) { user(id: $id) }", value!({ "id": "a" })).await.is_ok());

// Without a value for the variable, the argument has its default.
let response = run("query ($n: Int) { page(size: $n) }", value!({})).await.into_result().unwrap();
assert_eq!(response.data, value!({ "page": 20 }));
# }
```

### `@skip` 和 `@include` 的 null

`@skip` 或 `@include` 的变量为 null 时，请求出错。以前 null 等同于 `false`。客户端可以省略该变量以使用默认值，或发送 `false`：

以前：

```rust,ignore
let request = Request::new("query ($brief: Boolean = false) { value @skip(if: $brief) }")
    .variables(Variables::from_value(value!({ "brief": null })));
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let run = |variables: Value| {
    let request = Request::new("query ($brief: Boolean = false) { value @skip(if: $brief) }");
    schema.execute(request.variables(Variables::from_value(variables)))
};
assert!(run(value!({ "brief": null })).await.is_err());
assert!(run(value!({})).await.is_ok());
assert!(run(value!({ "brief": false })).await.is_ok());
# }
```

### 负零

变量 JSON 中的 `-0` 对 `Int`、`Long`、`BigInt`、`BigDecimal` 和 `ID` 来说是 0，与文档中一样。JSON 库把它当作浮点数 `-0.0` 传入，以前会被拒绝。因此 `0.0` 和 `-0.0` 也是 0。GraphQL 值中的浮点数 `-0.0` 写成 `0.0`。

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{*, http::{RequestOptions, receive_body}};

# struct Query;
#[Object]
impl Query { async fn double(&self, n: i32) -> i32 { n * 2 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let body = br#"{"query":"query ($n: Int!) { double(n: $n) }","variables":{"n":-0}}"#;
let request = receive_body(Some("application/json"), &body[..], RequestOptions::default()).await.unwrap();
assert_eq!(schema.execute(request).await.into_result().unwrap().data, value!({ "double": 0 }));
# }
```

### 没有查询的请求

空列表、没有 `query` 的请求，以及需要单个请求时传入的列表，都会以 `ParseRequestError` 拒绝。以前第一种是没有查询的请求，第二种是空查询的语法错误。

以前：

```rust,ignore
let request = receive_body(content_type, "[]".as_bytes(), MultipartOptions::default()).await?;
assert_eq!(request.query, "");
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::http::{RequestOptions, receive_batch_body};
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
for body in ["[]", "{}", r#"{"query":null}"#] {
    let request = receive_batch_body(Some("application/json"), body.as_bytes(), RequestOptions::default());
    assert!(request.await.is_err(), "{body}");
}
# }
```

### 更多文档会被拒绝

以下内容以前会被接受、忽略，或只是某个字段的错误：

| 文档中的内容 | 应改为 |
| --- | --- |
| 用字符串表示枚举：`status: "OPEN"` | `status: OPEN`。在变量的 JSON 中仍是字符串 |
| 为输入对象提供不是对象的值 | 对象 |
| 输入对象中重复的字段 | 每个字段一次 |
| 在 `@oneOf` 输入对象的字段中使用可空变量 | `$id: ID!`，或默认值 |
| 响应名称相同，但字段、参数或类型不同的两个字段，即使类型条件不同 | 别名 |
| 根部有两个字段，或在根部使用 `@skip`、`@include` 的订阅 | 每个字段一个操作 |
| `__typename` 上的参数、未知指令或选择集 | 去掉 |
| 写在默认值之前的变量指令，或不适用于变量的指令 | `($a: Int = 1 @dir)` |
| `query () { .. }` | `query { .. }` |

`ValidationMode::Fast` 以同样的方式检查变量的值和订阅的根部，省略其他大部分规则。

一个响应最多有 100 个校验错误，可用 `SchemaBuilder::limit_validation_errors` 更改。如果一个文档的字段为了响应名称的规则需要比较超过 1,000,000 次，它会被拒绝，可用 `SchemaBuilder::limit_field_comparisons` 更改。

用字符串表示枚举，以前是 `{ films(of: "EMPIRE") }`，以及两个同名的字段：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Episode { NewHope, Empire }

# struct Query;
#[Object]
impl Query { async fn films(&self, of: Episode) -> i32 { 1 } }
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute(r#"{ films(of: "EMPIRE") }"#).await.is_err());
assert!(schema.execute("{ films(of: EMPIRE) }").await.is_ok());

assert!(schema.execute("{ films(of: EMPIRE) films(of: NEW_HOPE) }").await.is_err());
assert!(schema.execute("{ films(of: EMPIRE) first: films(of: NEW_HOPE) }").await.is_ok());
# }
```

### 可空字段中的错误

可以为 `null` 的字段中的错误只会让该字段为 `null`，周围的字段不受影响。这适用于失败的解析函数、不被接受的参数和列表的元素。以前错误会连同外层的对象一起丢弃，常常一直到 `data`。

```graphql
type Query { user: User, version: String! }
```

如果 `user` 的解析函数失败，响应包含 `{"user": null, "version": "1.0"}` 和该错误。如果缺少某个字段时对象就没有意义，请返回 `Result<User>` 而不是 `Result<Option<User>>`。

无穷大或非数字的浮点数，以及无法序列化的标量，是其字段的错误，在 `Json`、映射或 `scalar!` 的类型内部也是如此。以前它们会写成 `null`，即使字段的类型是 `Float!`。

`Value` 不再能通过 `From` 从 `f64` 或 `f32` 转换，以前这类浮点数会变成 `null`。请使用 `Value::try_from(float)?`，或返回 `Option` 的 `Value::from_f64(float)`。传给 `FieldValue::value`、`InputValue::default_value`、`Error::with_extension` 或 `ErrorExtensionValues::set` 的浮点数也是如此。

以前：

```rust,ignore
let ratio = Value::from(ratio);
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User { name: String }

# struct Query;
#[Object]
impl Query {
    async fn user(&self) -> Result<Option<User>> { Err("The database is gone".into()) }
    async fn version(&self) -> &str { "1.0" }
    async fn ratio(&self) -> Option<f64> { Some(f64::INFINITY) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ user { name } version ratio }").await;
assert_eq!(response.data, value!({ "user": null, "version": "1.0", "ratio": null }));
assert_eq!(response.errors.len(), 2);

assert_eq!(Value::from_f64(f64::INFINITY), None);
assert_eq!(Value::try_from(0.5).unwrap(), value!(0.5));
# }
```

### 错误的顺序

响应中的错误按字段在查询中的顺序，以及列表成员的顺序排列。以前按字段完成的先后排列。曾经对它们排序，或用 `any` 查找的测试，现在可以按位置读取：

以前：

```rust,ignore
let mut paths: Vec<_> = response.errors.iter().map(|err| format!("{:?}", err.path)).collect();
paths.sort();
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use std::time::Duration;
# use graphql_turbo::{Object, EmptyMutation, EmptySubscription, PathSegment, Result, Schema};
# struct Query;
#[Object]
impl Query {
    async fn slow(&self) -> Result<Option<i32>> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        Err("slow".into())
    }
    async fn fast(&self) -> Result<Option<i32>> { Err("fast".into()) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute("{ slow fast }").await;
assert_eq!(response.errors[0].path(), [PathSegment::Field("slow".to_string())]);
assert_eq!(response.errors[1].path(), [PathSegment::Field("fast".to_string())]);
# }
```

### 超出范围的日期

公元 0 年之前或 9999 年之后的日期以及闰秒，是其字段的错误。以前会写出 `+10000-01-01` 这样的文本。如果用这样的日期表示“永不”，请返回 `null`：

以前：

```rust,ignore
async fn expires(&self) -> NaiveDate { NaiveDate::MAX }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate chrono;
# use chrono::NaiveDate;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn wrong(&self) -> Option<NaiveDate> { Some(NaiveDate::MAX) }
    async fn expires(&self) -> Option<NaiveDate> { Some(NaiveDate::MAX).filter(|day| *day != NaiveDate::MAX) }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert_eq!(schema.execute("{ wrong }").await.errors.len(), 1);
assert_eq!(schema.execute("{ expires }").await.into_result().unwrap().data, value!({ "expires": null }));
# }
```

### 游标

客户端保留的游标仍可读取。新的游标有三点不同：

- `chrono::DateTime<Utc>` 的游标包含纳秒。以前截断到微秒，同一微秒内的成员游标相同。
- 无穷大或非数字的浮点数会被拒绝，无论它本身是游标还是在 `OpaqueCursor` 中。浮点游标的错误是 `connection::FloatCursorError`，而不再是 `ParseFloatError`。
- `OpaqueCursor` 把 1e16 及以上的浮点数写成 `1e+21`，以前是 `1e21`。读取方式不变。

以前：

```rust,ignore
let cursor: String = at.encode_cursor();
let score: Result<f64, ParseFloatError> = f64::decode_cursor(text);
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate chrono;
use chrono::{DateTime, Utc};
use graphql_turbo::connection::{CursorType, FloatCursorError};

let at = DateTime::from_timestamp(0, 123_456_789).unwrap();
assert_eq!(at.encode_cursor()?, "1970-01-01T00:00:00.123456789Z");
// One of async-graphql.
assert!(DateTime::<Utc>::decode_cursor("1970-01-01T00:00:00.123456Z").is_ok());

let score: Result<f64, FloatCursorError> = f64::decode_cursor("NaN");
assert!(score.is_err());
assert!(f64::NAN.encode_cursor().is_err());
# Ok::<_, graphql_turbo::Error>(())
```

### 订阅

- 流中的 `Err` 元素会在带有该错误的响应之后结束订阅，这是规范的规定。以前其后的事件会继续发送。如果订阅应该在失败之后继续，请[把失败作为值返回](subscription.md#错误)，例如放在联合中。事件的某个字段出错不会结束订阅。
- 解析函数失败或参数不被接受时，订阅会以一个响应拒绝。
- 发送给 `Schema::execute` 的订阅会被拒绝。

以前：

```rust,ignore
#[Subscription]
impl Subscription {
    // After an `Err`, the next prices are sent.
    async fn price(&self) -> impl Stream<Item = Result<i32>> { prices() }
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# extern crate futures_util;
# use futures_util::{Stream, StreamExt, stream};
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct Price { cents: i32 }

#[derive(SimpleObject)]
struct Unknown { reason: String }

#[derive(Union)]
enum Tick { Price(Price), Unknown(Unknown) }

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# struct Subscription;
#[Subscription]
impl Subscription {
    // The first `Err` is the last event.
    async fn price(&self) -> impl Stream<Item = Result<i32>> {
        stream::iter([Ok(1), Err("closed".into()), Ok(2)])
    }

    // A failure as a value: the stream goes on.
    async fn tick(&self) -> impl Stream<Item = Tick> {
        stream::iter([
            Tick::Unknown(Unknown { reason: "closed".to_string() }),
            Tick::Price(Price { cents: 2 }),
        ])
    }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
# assert_eq!(schema.execute_stream("subscription { price }").count().await, 2);
# assert_eq!(schema.execute_stream("subscription { tick { __typename } }").count().await, 2);
# }
```

订阅的根上只能有一个字段。需要两个时，请发送两个操作：

以前：

```graphql
subscription { price tick { __typename } }
```

现在：

```graphql
subscription Price { price }
subscription Tick { tick { __typename } }
```

### 守卫

- 带有自己守卫的字段，现在还需要其对象的守卫通过。对象的守卫先执行。以前字段的守卫会取代对象的守卫。要保留以前的行为，请在字段上添加 `skip_object_guard`：

  ```rust,ignore
  #[Object(guard = "SignedIn")]
  impl Query {
      #[graphql(guard = "HasKey", skip_object_guard)]
      async fn status(&self) -> &str { "ok" }
  }
  ```

- 带有 `SimpleObject` 的结构体的守卫，也适用于其 `#[ComplexObject]` 的字段。
- 整个类型的守卫不能使用字段的参数。请把这样的守卫放在拥有该参数的字段上。
- 带有 `#[graphql(entity)]` 的解析函数的守卫，以及带有 `#[graphql(flatten)]` 的字段的守卫，都会执行。以前两者都被忽略，整个对象的守卫对它们也不起作用。
- 守卫在读取它不使用的参数之前执行，因此无权查看某个字段的客户端得到的是拒绝，而不是这些参数的错误。
- `GuardExt::and` 和 `GuardExt::or` 返回的类型有了名称：`guard::And` 和 `guard::Or`。它们只在模块 `guard` 中，不在 crate 的根中。

### 查询的限制

`limit_depth`、`limit_complexity`、`limit_recursive_depth`、`limit_nested_selections`、`limit_directives`、`limit_nested_directives` 和 `limit_aliases` 只计算要执行的操作及其片段，文档中的其他操作不计算在内。这些限制最先检查，所以超过限制的请求只有这一个错误。`limit_directives` 适用于每个可以写指令的位置：字段、片段、片段展开、变量和操作本身，而不仅是字段；不设置时为 32。关于限制的错误在扩展中带有 `limit`。

`limit_recursive_depth` 只计算字段。内联片段和展开的片段不计入其中，而是与字段一起受 `limit_nested_selections` 限制；它不设置时为 128。不启用特性 [`grow-stack`](limits.md#更深的请求) 时，两者都不能大于默认值，其中字段的默认值为 32。

有些限制现在带有默认值，见[限制](limits.md)。

### Cache-Control

只有每个需要最大时间的字段都有最大时间，响应才可以缓存。返回对象、接口或联合的字段需要它，根对象中返回标量或枚举的字段也需要它。它可以来自字段本身，也可以来自类型。

- 如果有一个字段没有，响应头是 `no-store`。以前会忽略这样的字段，因此不应缓存的响应可能被缓存。
- `max_age = 0` 表示不保存响应。以前等同于没有设置。
- 只有 `private` 而没有最大时间时，响应头是 `no-store`。
- 解析函数设置的响应头会代替本库的同名响应头，`Vary` 除外，它包含两者。在带有错误的响应中，`Cache-Control` 始终是本库的。
- `SchemaBuilder::default_max_age` 用于没有设置的字段。
- 只计算要执行的操作。
- 完全没有使用缓存控制的模式和以前一样没有响应头。被拒绝的请求是 `no-store`，字段出错的响应也是（以前没有响应头）。

参见[缓存控制](cache_control.md)。

以前：

```rust,ignore
#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn news(&self) -> i32 { 1 }

    // Ignored: the response had `max-age=60`.
    async fn weather(&self) -> i32 { 2 }
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    #[graphql(cache_control(max_age = 60))]
    async fn news(&self) -> i32 { 1 }

    #[graphql(cache_control(max_age = 30))]
    async fn weather(&self) -> i32 { 2 }

    async fn user(&self) -> i32 { 3 }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let header = async |document: &str| schema.execute(document).await.cache_control_header();
assert_eq!(header("{ news weather }").await.as_deref(), Some("max-age=30"));
assert_eq!(header("{ news user }").await.as_deref(), Some("no-store"));
# }
```

### Tracing 扩展

它的 span 和事件不再包含来自客户端或解析函数的值，因为那可能是个人数据：span `parse` 没有 `source`，事件 `error` 有 `code` 和 `path`，而没有文本。span `field` 的级别是 `DEBUG`，不再是 `INFO`，需要它们时请在过滤器中使用 `graphql_turbo::graphql=debug`。一个错误只有一个事件，而不是外层的每个对象各有一个。

以前，包含文档和错误的文本：

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing)
    .finish()
    .unwrap();
```

现在，同样的效果：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
use graphql_turbo::extensions::{TellOptions, Tracing};

let options = TellOptions::new().with_document(true).with_error_messages(true);
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(Tracing::with_options(options))
    .finish()
    .unwrap();
```

### OpenTelemetry 扩展

它的 span 同样不再包含来自客户端或解析函数的值：span `parse` 没有 `graphql.source` 和 `graphql.variables`，事件 `error` 有 `graphql.error.code`，而没有作为 `graphql.error` 的文本。每个错误都是 span `request` 或 `subscribe` 的一个事件，带有 `graphql.error.path`；如果其字段有 span，则也是该 span 的事件，标量默认没有 span。它位于 `graphql-turbo-extras` 包中。

以前，包含全部内容：

```rust,ignore
OpenTelemetry::new(tracer)
```

现在，同样的效果：

```rust,ignore
OpenTelemetry::new(tracer).with_options(
    TellOptions::new()
        .with_document(true)
        .with_variables(true)
        .with_error_messages(true),
)
```

### 联邦

`_entities` 分别回答每个 representation。找不到的是 `null`，失败的也是 `null`，且错误的路径中带有它的索引。以前一次失败会使全部数据丢失，所以现在解析函数可以表示没有这样的实体：

以前：

```rust,ignore
#[graphql(entity)]
async fn user(&self, id: ID) -> Result<User> {
    find(&id).ok_or_else(|| "No such user".into())
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
#[derive(SimpleObject)]
struct User { id: ID }

# struct Query;
#[Object]
impl Query {
    #[graphql(entity)]
    async fn user(&self, id: ID) -> Option<User> { (id == "1").then_some(User { id }) }
#     async fn value(&self) -> i32 { 1 }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
let response = schema.execute(r#"{
    _entities(representations: [{ __typename: "User", id: "1" }, { __typename: "User", id: "2" }]) {
        ... on User { id }
    }
}"#).await;
assert_eq!(response.data, value!({ "_entities": [{ "id": "1" }, null] }));
# }
```

子图的 SDL 在顺序和转义上也有所不同。请用新的 SDL 组合一次并查看差异。

## 集成

### 请求的选项

`http::RequestOptions` 包含请求的所有限制，`MultipartOptions` 也在其中。在 axum 中，提取器使用层 `GraphQLOptions`，处理器使用 `GraphQL::options`：

以前：

```rust,ignore
let app = Router::new()
    .route("/graphql", post(graphql))
    .layer(Extension(MultipartOptions::default().max_num_files(10)));
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use axum::{Router, routing::post};
# use graphql_turbo::*;
use graphql_turbo::http::{MultipartOptions, RequestOptions};
use graphql_turbo_axum::{GraphQL, GraphQLOptions, GraphQLRequest};

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
# async fn graphql(_request: GraphQLRequest) {}
let options = RequestOptions::default().multipart(MultipartOptions::default().max_num_files(10));
let app: Router = Router::new()
    .route("/graphql", post(graphql))
    .layer(GraphQLOptions(options.clone()))
    .route_service("/simple", GraphQL::new(schema).options(options));
```

在 actix-web 中，它们放在 `app_data` 中，不使用 `web::Data`。不会读取单独的 `MultipartOptions`，请把它放进 `RequestOptions`：

以前：

```rust,ignore
let app = App::new().app_data(MultipartOptions::default().max_num_files(10));
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate actix_web;
use actix_web::App;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_num_files(10));
let app = App::new().app_data(options);
```

actix-web 的 WebSocket 使用 `tokio` 的通道代替 `async-channel`，你的代码不受影响。

**不带 schema 类型的处理器。** `GraphQL` 和 `GraphQLSubscription` 不再有类型参数。代码中写出这些类型的地方请去掉参数：

以前：

```rust,ignore
fn endpoint(schema: AppSchema) -> GraphQL<AppSchema> {
    GraphQL::new(schema)
}
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# use graphql_turbo::*;
use graphql_turbo_axum::GraphQL;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
# type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;
fn endpoint(schema: AppSchema) -> GraphQL {
    GraphQL::new(schema)
}
```

**自己的集成中的 WebSocket。** 为服务器的套接字实现 `http::WsTransport`，并用 `http::WebSocketConnection` 提供服务。它包含以前每个集成都要自己编写的限制、计时器和关闭代码。`http::IncomingRequest` 对 HTTP 请求做同样的事。见[自己的服务器](http_requests.md#自己的服务器)。

`WsMessage::Close` 包含 `WsCloseCode` 而不是数字，其 `code()` 是这个数字。`into_text` 和 `into_close` 返回 `Option`，代替 `unwrap_text` 和 `unwrap_close`。

**WebSocket 协议的名称。** `http::WebSocketProtocols` 的变体按请求头 `Sec-WebSocket-Protocol` 中的名称命名：`GraphQLWS` 改为 `GraphqlTransportWs`，`SubscriptionsTransportWS` 改为 `GraphqlWs`。编译器会为 `GraphQLWS` 建议 `GraphqlWs`，但那是另一个协议。

**你自己的处理函数中的 `multipart/mixed`。** `http::create_multipart_mixed_stream` 已移除。`http::IncomingRequest` 返回的 `http::Exchange` 会判断客户端是否需要分段，并以分段响应。`http::is_accept_multipart_mixed(accept)` 改为 `http::accepts_multipart_mixed([accept])`。

### 提供 WebSocket 的唯一方式

两个集成都由 `GraphQLSubscription` 提供连接，其他服务器使用 `http::WebSocketConnection`。以前为了传入自己的数据而自己升级连接的处理函数，现在用 `GraphQLSubscription::start_with_data` 启动连接。

| 以前 | 现在 |
| --- | --- |
| `async-graphql-axum` 的 `GraphQLProtocol` | 没有替代。`GraphQLSubscription` 自己根据请求头选择协议 |
| 处理函数中的 `GraphQLWebSocket::new(stream, schema, protocol).serve()` | `subscriptions.start(parts)`，其中 `subscriptions` 是路由器状态中的 `GraphQLSubscription`，`parts` 是提取器 `http::request::Parts` |
| `GraphQLWebSocket::with_data` | `subscriptions.start_with_data(parts, data)`；如果不需要等待，使用 `GraphQLSubscription::request_data` |
| `GraphQLWebSocket::on_connection_init`、`on_ping` 和 `keepalive_timeout` | `http::WebSocketOptions` 的 `on_connection_init`、`on_ping` 和 `keepalive_interval`，由 `GraphQLSubscription::options` 接收 |
| 用于 sink 和流的 `GraphQLWebSocket::new_with_pair` | `http::MessageTransport`，由 `http::WebSocketConnection` 提供服务 |
| 用于消息流的 `http::WebSocket::new` 和 `from_message_stream` | 在 `http::WsTransport` 上提供服务的 `http::WebSocketConnection`。`http::MessageTransport` 可以由流和发送消息的方法创建它 |
| `http::ClientMessage` | 没有替代。`http::WebSocketConnection` 直接接收原始消息 |
| 处理函数中的 `WebSocketUpgrade::max_message_size` 等设置 | `RequestOptions` 的 `max_json_size`，以及 `WebSocketOptions` 的 `max_frame_size` 和 `read_buffer_size` |

以前：

```rust,ignore
async fn subscribe(
    State(schema): State<AppSchema>,
    headers: HeaderMap,
    protocol: GraphQLProtocol,
    upgrade: WebSocketUpgrade,
) -> Response {
    let mut data = Data::default();
    data.insert(session(&headers).await);
    upgrade
        .protocols(ALL_WEBSOCKET_PROTOCOLS)
        .on_upgrade(move |stream| {
            GraphQLWebSocket::new(stream, schema, protocol)
                .with_data(data)
                .serve()
        })
}

let app = Router::new().route("/ws", get(subscribe)).with_state(schema);
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
use axum::{
    Router, extract::State,
    http::{HeaderMap, request::Parts},
    response::Response, routing::get,
};
use graphql_turbo_axum::GraphQLSubscription;

# struct Session;
# async fn session(_: &HeaderMap) -> Session { Session }
async fn subscribe(State(subscriptions): State<GraphQLSubscription>, parts: Parts) -> Response {
    let mut data = Data::default();
    data.insert(session(&parts.headers).await);
    subscriptions.start_with_data(parts, data).await
}

# fn app(schema: impl Executor) -> Router {
let app = Router::new()
    .route("/ws", get(subscribe))
    .with_state(GraphQLSubscription::new(schema));
# app
# }
```

与 actix-web 一起使用时，`GraphQLSubscription::start_with_data` 接收请求、载荷和数据。

### 一次真实迁移中遇到的问题

**不用处理函数传递 HTTP 请求中的数据。** 只为传递请求头或扩展而编写的查询处理函数仍然有效。`GraphQL::request_data` 也能做到，对于连接则使用 `GraphQLSubscription::request_data`。使用服务时需要编译的内容更少，因为 axum 会为处理函数的类型再次编译它。参见[关于 axum 的一章](integrations_to_axum.md#服务和处理函数)。

以前（现在仍然可用）：

```rust,ignore
async fn graphql(
    State(schema): State<AppSchema>,
    headers: HeaderMap,
    request: GraphQLRequest,
) -> GraphQLResponse {
    schema.execute(request.into_inner().data(headers)).await.into()
}

let app = Router::new().route("/graphql", post(graphql)).with_state(schema);
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# use graphql_turbo::*;
# #[derive(Default, SimpleObject)]
# struct Query { a: i32 }
# let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription).finish().unwrap();
use axum::{Router, routing::post_service};
use graphql_turbo_axum::GraphQL;

let service = GraphQL::new(schema).request_data(|parts, data| {
    data.insert(parts.headers.clone());
});
let app: Router = Router::new().route("/graphql", post_service(service));
```

**WebSocket 的设置。** 两个集成的设置都在 `http::WebSocketOptions` 中，由 `GraphQLSubscription::options` 接受：`on_connection_init`、`on_ping`、`keepalive_interval`（以前是 `keepalive_timeout`）以及[所有其他设置](websockets.md#限制)。

**actix-web 中订阅的回调。** `GraphQLSubscription` 用于任意多个连接，因此会多次调用 `on_connection_init` 和 `on_ping`：它们是 `Fn`，需要克隆交给 future 的内容。`with_data` 变成了 `start_with_data` 的参数。它也可以只创建一次，交给 `web::get().to(..)`，并用 `request_data` 从 HTTP 请求中取得数据。

以前：

```rust,ignore
GraphQLSubscription::new(schema)
    .with_data(data)
    .on_connection_init(move |payload| async move { connect(pool, payload).await })
    .start(&request, payload)
```

现在：

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use actix_web::{HttpRequest, HttpResponse, web};
# use graphql_turbo::{*, http::WebSocketOptions};
# use graphql_turbo_actix_web::GraphQLSubscription;
# #[derive(Clone)]
# struct Pool;
# async fn connect(_: Pool, _: Value) -> Result<Data> { Ok(Data::default()) }
# fn start(schema: impl Executor, pool: Pool, data: Data, request: HttpRequest, payload: web::Payload) -> actix_web::Result<HttpResponse> {
let options = WebSocketOptions::default();
GraphQLSubscription::new(schema)
    .options(options.on_connection_init(move |payload| connect(pool.clone(), payload)))
    .start_with_data(&request, payload, data)
# }
```

**同一路由上的第二个层。** 如果 `axum::Extension(options)` 是 `MethodRouter` 的第二个 `.layer`，编译器无法得知第一个层的错误类型（``type annotations needed``）。axum 集成的 `GraphQLOptions` 不需要写明类型：

```rust
# extern crate graphql_turbo_axum;
# extern crate graphql_turbo;
# extern crate axum;
# use axum::{Router, extract::DefaultBodyLimit, routing::post};
use graphql_turbo::http::RequestOptions;
use graphql_turbo_axum::{GraphQLOptions, GraphQLRequest};

# async fn graphql(_request: GraphQLRequest) {}
let options = RequestOptions::default().max_json_size(64 * 1024 * 1024);
let app: Router = Router::new().route(
    "/graphql",
    post(graphql)
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(GraphQLOptions(options)),
);
```

**扩展中根类型的名称。** `registry::Registry` 中的文本是 `registry::Text`，也就是 `Cow<'static, str>`，没有 `as_str`：

以前：

```rust,ignore
let query = registry.query_type.as_str();
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::registry::Registry;

fn query(registry: &Registry) -> &str {
    &registry.query_type
}
```

**注册表的类型。** `Registry::types` 是 `graphql_turbo::hash::IndexMap`。读取方式与以前相同，在已完成的 schema 中仍按名称排序。只有它的类型写法不同，并且没有 `range`：

以前：

```rust,ignore
fn connections(types: &BTreeMap<String, MetaType>) -> usize {
    let types = types.range("A".to_string().."N".to_string());
    types.filter(|(name, _)| name.ends_with("Connection")).count()
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    hash::IndexMap,
    registry::{MetaType, Text},
};

fn connections(types: &IndexMap<Text, MetaType>) -> usize {
    let types = types.iter().filter(|(name, _)| ("A".."N").contains(&&***name));
    types.filter(|(name, _)| name.ends_with("Connection")).count()
}
```

**注册表的字段。** `MetaField`、`MetaInputValue` 和 `MetaEnumValue` 以函数代替公开字段。文本是 `&str`，列表是切片。用 `new` 创建，用名称以 `set_` 开头的函数修改某一部分。字段的参数通过 `args_mut` 修改。

以前：

```rust,ignore
field.deprecation.is_deprecated() && field.name.starts_with("old")
field.description = Some("Its number".to_string());
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::registry::MetaField;

fn is_old(field: &MetaField) -> bool {
    field.deprecation().is_deprecated() && field.name().starts_with("old")
}

fn describe(field: &mut MetaField) {
    field.set_description(Some("Its number".into()));
}
```

**注册表中类型的内容。** `MetaType` 的变体只包含该种类特有的内容，例如 `fields`、`possible_types`、`enum_values` 和 `input_fields`。所有类型共有的内容用函数读取，用名称以 `set_` 开头的函数修改。类型用对应种类的构建器创建：`ScalarBuilder`、`ObjectBuilder`、`InterfaceBuilder`、`UnionBuilder`、`EnumBuilder` 或 `InputObjectBuilder`。

以前：

```rust,ignore
let MetaType::Object { name, keys, directive_invocations, .. } = ty else {
    return;
};
if name == "User" && keys.is_none() {
    directive_invocations.push(shareable);
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{
    hash::IndexMap,
    registry::{MetaDirectiveInvocation, MetaField, MetaType, ObjectBuilder, Text},
};

fn share(ty: &mut MetaType, shareable: MetaDirectiveInvocation) {
    if matches!(ty, MetaType::Object { .. }) && ty.name() == "User" && ty.keys().is_empty() {
        ty.set_directive_invocations(vec![shareable]);
    }
}

fn object(name: Text, fields: IndexMap<Text, MetaField>) -> MetaType {
    ObjectBuilder::new(name, fields)
        .tags(vec!["internal".into()])
        .build()
}
```

**以字节读取上传的文件。** 文件现在可能在磁盘上，所以读取 `UploadValue::content` 会阻塞线程。`into_async_read` 不会：

```rust
# extern crate graphql_turbo;
use graphql_turbo::{Context, Result, Upload, futures_util::AsyncReadExt};

async fn read(ctx: &Context<'_>, file: Upload) -> Result<Vec<u8>> {
    let upload = file.value(ctx)?;
    if upload.size() > 1024 * 1024 {
        return Err("The file is too large".into());
    }
    let mut bytes = Vec::new();
    upload.into_async_read().read_to_end(&mut bytes).await?;
    Ok(bytes)
}
```

**没有类型的 WebSocket 载荷。** 直接读取 `serde_json::Value` 的代码可以继续这样做，需要特性 `serde_json`：

以前：

```rust,ignore
let subscription = GraphQLWebSocket::new(stream, schema, protocol)
    .on_connection_init(|value: serde_json::Value| async move {
        let mut data = Data::default();
        data.insert(value["token"].to_string());
        Ok(data)
    });
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::{Data, Result, Value};
async fn on_connection_init(value: Value) -> Result<Data> {
    let value = value.into_json()?;
    let mut data = Data::default();
    data.insert(value["token"].to_string());
    Ok(data)
}
```

### actix-web 的批量请求

处理器 `GraphQL` 会像 axum 的那样，用响应的列表回答请求的列表。以前它会拒绝，使用 `allow_batch(false)` 仍然如此。

以前，不接受批量请求的服务器：

```rust,ignore
let app = App::new().service(web::resource("/").to(GraphQL::new(schema)));
```

现在：

```rust
# extern crate graphql_turbo_actix_web;
# extern crate graphql_turbo;
# extern crate actix_web;
# use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
# struct Query;
# #[Object]
# impl Query { async fn version(&self) -> &str { "1.0" } }
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
use actix_web::{App, web};
use graphql_turbo::http::RequestOptions;
use graphql_turbo_actix_web::GraphQL;

let app = App::new()
    .app_data(RequestOptions::default().allow_batch(false))
    .service(web::resource("/").to(GraphQL::new(schema)));
```

### HTTP 状态码和内容类型

已经执行的请求状态码为 200，即使含有错误。在执行之前被拒绝的请求有自己的状态码，其响应没有 `data`；以前 `data` 是 `null`：

| 状态码 | 情况 |
| --- | --- |
| 400 | 请求体不是 JSON，文档无法解析，或缺少下一节所说的请求头 |
| 422 | 文档、变量或操作名称不符合要求，超过了某个限制，或 JSON 不是 GraphQL 请求 |
| 405 | 用 `GET` 发送变更或订阅，或使用 `GET` 和 `POST` 以外的方法 |
| 406 | 客户端既不接受 `application/json`，也不接受 `application/graphql-response+json` |
| 413 | JSON 或文件超过限制，或者值、文件、部分或头过多 |
| 415 | 内容类型不是 JSON，或者是 `multipart/form-data` 但没有启用相应特性，或请求体经过编码 |

- `POST` 需要内容类型 `application/json`。以前任何内容类型，甚至没有内容类型，都会当作 JSON 读取。
- 除非客户端只接受 `application/json`，拒绝会以 `application/graphql-response+json` 发送。所有内容类型都带有 `charset=utf-8`。
- 响应体总是 GraphQL 响应。以前 axum 集成对无法读取的请求发送纯文本。

有些客户端把 200 以外的状态码都当作网络故障，不显示错误。对于这些客户端，`RequestOptions::legacy_status(true)` 会以状态码 200 和 `application/json` 回应每个能够读取的 GraphQL 请求，除非客户端更偏好 `application/graphql-response+json`：

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::RequestOptions;

let options = RequestOptions::default().legacy_status(true);
```

在 axum 中，用 `GraphQL::new(schema).options(options)` 传入选项，提取器则使用 `graphql_turbo_axum::GraphQLOptions(options)` 层。在 actix-web 中，使用 `App::new().app_data(options)`，不要加 `web::Data`。

### 上传和 GET 需要请求头

任何人的网页都能带着用户的 cookie 发送 multipart 请求或 `GET` 请求。两者都需要请求头 `x-graphql-turbo-preflight` 或 `apollo-require-preflight`，值例如 `1`，它会让浏览器先询问你的服务器。缺少时状态码为 400，错误码为 `PREFLIGHT_REQUIRED`。

```text
curl https://example.com/graphql \
  -H 'x-graphql-turbo-preflight: 1' \
  -F operations='{"query":"mutation ($file: Upload!) { add(file: $file) }","variables":{"file":null}}' \
  -F map='{"0":["variables.file"]}' \
  -F 0=@picture.png
```

`GET` 请求也可以改用内容类型 `application/json`。`GraphiQLSource` 的页面发送 `POST` 请求，不需要任何处理。如果你在其他来源的页面会发送这样的请求，请在服务器的 CORS 设置中允许该请求头。`RequestOptions::also_preflight_headers` 添加其他请求头，`only_preflight_headers` 替换这两个，`RequestOptions::preflight_check(false)` 会关闭检查。只有在服务器不依赖 cookie、不依赖浏览器自动添加的其他凭据，也不依赖自己处于内部网络时，才应关闭。

### 限制

除非自己设置，以下各项以前没有限制：

| 限制 | 默认值 | 设置方法 |
| --- | --- | --- |
| 请求的 JSON，以及上传的 `operations` 和 `map` | 16 MiB | `RequestOptions::max_json_size` |
| 该 JSON 中的值的数量 | 250,000 | `RequestOptions::max_json_values` |
| 一个批次中的请求数 | 1,000 | `RequestOptions::max_batch_size`、`RequestOptions::allow_batch` |
| 一个上传的文件 | 256 MiB | `MultipartOptions::max_file_size` |
| 一个请求的文件数 | 64 | `MultipartOptions::max_num_files` |
| 一个请求的所有文件 | 1 GiB | `MultipartOptions::max_upload_size` |
| 没有 `tempfile` 时一个请求的所有文件，它们保存在内存中 | 64 MiB | `MultipartOptions::max_upload_memory` |

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::{MultipartOptions, RequestOptions};

let options = RequestOptions::default()
    .max_json_size(1024 * 1024)
    .multipart(MultipartOptions::default().max_file_size(2 * 1024 * 1024 * 1024));
```

axum 的 `DefaultBodyLimit` 对处理函数和提取器不起作用。如果你以前提高了它，请把 `max_json_size` 设为相同的值。`max_num_files` 计算的是文件数；以前它限制的是整个请求的大小。文件的限制接受数字或 `None`。

如果上传含有 `map` 没有列出的文件、两个同名的部分，`map` 两次列出同一个文件，或 `map` 中有路径不指向任何变量，也会被拒绝。以前这些部分会被丢弃，或以最后一个为准。客户端必须发送文件对应的变量，通常为 `null`。`Request::set_upload` 返回是否存在这样的变量。

### 编码过的请求体

如果请求体带有 `Content-Encoding`，而处理函数前面没有任何层对它解码，会以状态码 415 和错误码 `UNSUPPORTED_CONTENT_ENCODING` 拒绝。以前会把它当作 JSON 读取。上传中 `Content-Transfer-Encoding` 为 `base64` 等编码的部分，会以 `UPLOAD_ENCODING_NOT_SUPPORTED` 拒绝。以前会按编码后的形式保存。[axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md) 的章节说明了压缩所需的层的顺序。

### WebSocket

使用协议 `graphql-transport-ws` 时：

| 关闭码 | 情况 | 以前 |
| --- | --- | --- |
| 1009 | 一条消息的字节超过 `max_json_size`，或值超过 `max_json_values` | |
| 3008 | 客户端在 `keepalive_interval`（默认 30 秒）的时间内没有发送任何内容 | 可能保持连接 |
| 4400 | 不属于该协议、没有 `query`，或 id 超过 1,024 字节的消息 | 1002 |
| 4401 | 连接被接受之前的 `subscribe` | 1011 |
| 4403 | `on_connection_init` 返回错误 | 1002 |
| 4408 | 没有及时收到 `connection_init` | |
| 4409 | 正在使用的 id | 新的操作取代旧的 |
| 4429 | 第二个 `connection_init` | |

- 在两个集成和两种协议中，等待 `connection_init` 的时间都是 3 秒。用 `WebSocketOptions::connection_init_timeout` 更改。
- 被拒绝的操作以一条 `error` 消息结束，不再是一条 `next` 和一条 `complete`。
- 如果客户端在 30 秒内没有接收消息的任何内容，连接会结束，其所有操作也随之结束。用 `WebSocketOptions::write_timeout` 更改，`None` 关闭这项检查。以前服务端会无限期地等待。
- 一个连接最多同时有 200 个操作，用 `max_operations` 更改；使用 `LimitMode::SafeMax` 时为 10,000 个。超出的操作以一条代码为 `TOO_MANY_OPERATIONS` 的 `error` 消息结束。
- 这些操作的请求合计最多占用约 64 MiB，用 `max_operations_size` 更改。超出的操作以同样的方式结束，代码为 `OPERATIONS_TOO_LARGE`。查询的每个字节按 40 字节计算，因为它的文档会保留到操作结束。
- 使用 `GraphQLSubscription` 时，一条消息最多为 `RequestOptions` 的 `max_json_size`，即 16 MiB。在 axum 中原来是 64 MiB。用一个帧发送的消息最多 1 MiB，在 axum 中原来是 16 MiB。[`WebSocketOptions::max_frame_size`](websockets.md#消息的大小) 可以提高它。
- 主机或端口与请求不同的网页以状态 403 被拒绝。如果[你的页面在别处](websockets.md#其他网站的页面)，请设置 `WebSocketOptions::origin_policy`。以前没有检查。
- 服务端[每 30 秒](websockets.md#已经离开的客户端)询问一次客户端是否还在，没有回答时关闭连接。按照协议，`graphql-transport-ws` 的客户端必须用 `pong` 回答 `ping`。`keepalive_interval(None)` 关闭这项检查。以前 actix-web 每 5 秒发送一个 ping 帧，并等待回答 10 秒。使用较旧的协议 `graphql-ws` 时，服务端还会发送 `ka` 消息。

需要更长时间才发送 `connection_init` 的客户端，以前和现在：

```rust,ignore
GraphQLWebSocket::new(stream, schema, protocol).serve()
```

```rust
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# use std::time::Duration;
# use graphql_turbo::Executor;
use graphql_turbo::http::WebSocketOptions;
use graphql_turbo_axum::GraphQLSubscription;

# fn subscriptions(schema: impl Executor) -> GraphQLSubscription {
let options = WebSocketOptions::default().connection_init_timeout(Duration::from_secs(10));
GraphQLSubscription::new(schema).options(options)
# }
```

## 解析器

这一节面向直接使用 `graphql-turbo-parser` 或与它相同的 `graphql_turbo::parser` 的代码。`parser::Value` 是可以含有变量的值，例如 `Field::get_argument` 的返回值。`graphql_turbo::Value` 是不含变量的值，`graphql_turbo::ConstValue` 是同一个类型。使用这些名称不需要依赖 `graphql-turbo-value`。

| 以前 | 现在 |
| --- | --- |
| `Error::Syntax { message, start, end }` | `Error::Syntax { kind, pos }`。文字由 `kind` 给出 |
| `Error::RecursionLimitExceeded` | 带有 `pos`，只用于值和类型。选择集使用 `Error::TooManyNestedSelections` |
| `Pos { line: usize, column: usize }` | 两者都是 `u32` |
| 指令、参数和选择使用 `Vec` | 使用 `Shared`，读取方式与切片一样。`Shared::to_mut` 给出可修改的 `Vec` |
| 片段和操作使用 `HashMap` | 使用按文档顺序的 `IndexMap`，参见[映射](#映射) |
| 以字面量创建 `DirectiveDefinition { .. }`、`SchemaDefinition { .. }` 等 | 新增字段 `description`、`directives`、`extend` |

以前：

```rust,ignore
match parse_query(source) {
    Err(Error::Syntax { message, start, .. }) => eprintln!("{}: {message}", start.line),
    Err(err) => eprintln!("{err}"),
    Ok(mut document) => {
        if let DocumentOperations::Multiple(operations) = &mut document.operations {
            operations.get_mut("A").unwrap().node.directives.clear();
        }
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::parser::{Error, parse_query, types::DocumentOperations};

let Err(Error::Syntax { kind, pos }) = parse_query("{ a(b: ) }") else { panic!() };
assert_eq!((pos.line, pos.column), (1, 8));
eprintln!("{}: {kind}", pos.line);

let mut document = parse_query("query A @log { a }").unwrap();
if let DocumentOperations::Multiple(operations) = &mut document.operations {
    let operation = &mut operations["A"];
    assert_eq!(operation.node.directives.len(), 1);
    operation.node.directives.to_mut().clear();
}
```

有些文档的读取方式不同。关键字必须是完整的名称，`queryA { a }` 会被拒绝；`query () { a }`、名为 `on` 的片段、`[01]`、输入对象中重复的字段，以及写在默认值之前的变量指令也会被拒绝。字符串中的 `\u{1F600}` 是一个字符。块字符串中的 `\"""` 表示 `"""`。

## 已移除的内容

| 已移除 | 替代 |
| --- | --- |
| poem、rocket、warp 和 tide 的集成 | axum 或 actix-web，或者用 `graphql_turbo::http` 的函数自己编写集成 |
| actix-web 集成的 `http2` 特性（原为默认） | 在自己的清单中启用 `actix-web` 本身的 `http2` 特性 |
| WebAssembly 目标 | |
| 扩展 `ApolloPersistedQueries` 及 `CacheStorage`、`LruCacheStorage` | [`SchemaBuilder::persisted_queries`](persisted_queries.md) |
| 特性 `boxed-trait` | 不需要。扩展的钩子总是装箱的 |
| 选项 `SDLExportOptions::include_specified_by` | 不需要。`@specifiedBy` 总会写出 |

如果从 7.x 迁移，以下内容也已移除。8.0.0 的候选版本已经移除了它们：

| 已移除 | 替代 |
| --- | --- |
| GraphQL Playground 和 Altair 页面 | `http::GraphiQLSource`，需要特性 `graphiql` |
| `GraphiQLSource::plugins` | |
| 校验器 `email`、`url`、`ip`、`uuid` 和 `min_password_strength` | `graphql-turbo-extras` 的 `EmailAddress`、`url::Url`、`std::net::IpAddr`、`uuid::Uuid`，或 `custom` 校验器 |
| 特性 `bigdecimal` | 特性 `big-numbers` 的 [`BigDecimal`](custom_scalars.md#任意大小的数字)，该库可以读取它的文本。带小数点的参数必须是字符串，即 `"1.5"` |
| 特性 `bson`、`cbor`、`hashbrown` 和 `smol_str` | [自定义标量](custom_scalars.md) |
| 主包中的扩展 `OpenTelemetry` | `graphql-turbo-extras` 中的同名扩展，需要其特性 `opentelemetry` |
| 特性 `custom-error-conversion` | trait `ErrorExtensions` |
| 特性 `tokio-sync`、`tokio-timer` 和 `unblock` | 定时器使用 `tokio`；`tempfile` 使用 tokio 的线程 |

### 不再导出的内容

不再导出 `async_graphql::async_trait` 和 `async_graphql::static_assertions_next`。本库不需要它们。如果你自己的 trait 需要，请直接依赖 `async-trait`。

以前：

```rust,ignore
#[async_graphql::async_trait::async_trait]
trait Store {
    async fn get(&self, id: u64) -> Option<String>;
}
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::BoxFuture;

trait Store: Send + Sync {
    fn get(&self, id: u64) -> BoxFuture<'_, Option<String>>;
}
# fn _is_dyn(_: &dyn Store) {}
```

以下内容也已移除，只影响直接使用它们的代码：

| 已移除 | 改用 |
| --- | --- |
| `FieldError`、`FieldResult` | `Error`、`Result` |
| 类型 `MergedObject` 和 `MergedObjectTail` | 与以前一样的 `#[derive(MergedObject)]` |
| `resolver_utils::EnumItem`、`enum_name_of` | [`EnumType::NAMES` 和 `VALUES`](#枚举的成员) |
| `RAW_VALUE_TOKEN` | 特性 `raw_value`，它会启用 `serde_json` |
| 用于校验器的 `num_traits::AsPrimitive` | [`validators::Number`](#你自己的数字类型) |

### 已移除的集成

从 poem、rocket、warp 或 tide 迁移到 axum：

以前：

```rust,ignore
let app = Route::new().at("/graphql", get(graphiql).post(async_graphql_poem::GraphQL::new(schema)));
Server::new(TcpListener::bind("0.0.0.0:8000")).run(app).await
```

现在：

```rust,no_run
# extern crate graphql_turbo;
# extern crate graphql_turbo_axum;
# extern crate axum;
# extern crate tokio;
use axum::{Router, response::{Html, IntoResponse}, routing::get, serve::ListenerExt};
use graphql_turbo::{*, http::GraphiQLSource};
use graphql_turbo_axum::GraphQL;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
async fn graphiql() -> impl IntoResponse {
    Html(GraphiQLSource::build().endpoint("/graphql").finish())
}

# #[tokio::main]
# async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
let schema = Schema::build(Query, EmptyMutation, EmptySubscription).finish()?;
let app = Router::new().route("/graphql", get(graphiql).post_service(GraphQL::new(schema)));
let listener = tokio::net::TcpListener::bind("0.0.0.0:8000").await?.tap_io(|connection| {
    let _ = connection.set_nodelay(true);
});
axum::serve(listener, app).await?;
# Ok(())
# }
```

### GraphQL Playground 页面

以前：

```rust,ignore
let page = playground_source(GraphQLPlaygroundConfig::new("/graphql").subscription_endpoint("/ws"));
```

现在：

```rust
# extern crate graphql_turbo;
use graphql_turbo::http::GraphiQLSource;

let page = GraphiQLSource::build().endpoint("/graphql").subscription_endpoint("/ws").finish();
```

### 持久化查询的扩展

以前：

```rust,ignore
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .extension(ApolloPersistedQueries::new(LruCacheStorage::new(256)))
    .finish();
```

现在：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
use graphql_turbo::persisted_queries::PersistedQueries;

# struct Query;
# #[Object]
# impl Query { async fn value(&self) -> i32 { 1 } }
let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    .persisted_queries(PersistedQueries::Automatic { store: None })
    .document_cache(DocumentCacheOptions { entries: 256, ..Default::default() })
    .finish()?;
# Ok::<_, SchemaError>(())
```

### 持久化查询

客户端的协议不变：`extensions.persistedQuery` 带有 `sha256Hash`。响应带有错误码：`PERSISTED_QUERY_NOT_FOUND` 和 `PERSISTED_QUERY_NOT_SUPPORTED` 的状态码为 200，让客户端发送文本；拒绝时是 `PERSISTED_QUERY_HASH_MISMATCH`、`PERSISTED_QUERY_INVALID` 或 `PERSISTED_QUERY_NOT_IN_LIST`。前两者的消息是 `PersistedQueryNotFound` 和 `PersistedQueryNotSupported`，Apollo 的客户端会查找它们。查询只有在通过校验之后才会登记。

读取哈希的扩展应使用 `Request::persisted_query`。它不再位于 `Request::extensions` 中，后者现在是 `BTreeMap`，不再是 `HashMap`。

以前：

```rust,ignore
let hash = request.extensions.get("persistedQuery");
request.extensions = Extensions(HashMap::from([("name".to_string(), value!(1))]));
```

现在：

```rust
# extern crate graphql_turbo;
# use std::collections::BTreeMap;
# use graphql_turbo::*;
# let mut request = Request::new("{ value }");
let hash = request.persisted_query.map(|hash| hash.to_string());
request.extensions = BTreeMap::from([("name".to_string(), value!(1))]).into();
# assert_eq!(hash, None);
```

没有启用该特性，或使用 `PersistedQueries::Off` 时，只有哈希的请求会得到 `PERSISTED_QUERY_NOT_SUPPORTED`。以前是语法错误。

### 已移除的校验器

类型比校验器表达得更多，客户端也能在模式中看到它。其余情况请自行编写检查：

以前：

```rust,ignore
async fn allow(
    &self,
    #[graphql(validator(ip))] address: String,
    #[graphql(validator(uuid))] user: String,
    #[graphql(validator(min_password_strength = 3))] password: String,
) -> bool { true }
```

现在：

```rust
# extern crate graphql_turbo;
# use std::net::IpAddr;
# use graphql_turbo::*;
fn strong(password: &String) -> Result<(), &'static str> {
    if password.chars().count() < 12 { Err("at least 12 characters") } else { Ok(()) }
}

# struct Query;
#[Object]
impl Query {
    async fn allow(
        &self,
        address: IpAddr,
        user: Uuid,
        #[graphql(secret, validator(custom = "strong"))] password: String,
    ) -> bool { true }
}
```

### 其他 crate 的标量

特性 `big-numbers` 的 `BigDecimal` 取代了 crate `bigdecimal` 的类型。它没有算术运算：把它的文本交给你用来计算的库。客户端发送 `"1.5"`，因为带小数点的 JSON 数字不精确。

以前：

```rust,ignore
async fn price(&self, net: bigdecimal::BigDecimal) -> bigdecimal::BigDecimal { net * 2 }
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
# use graphql_turbo::*;
# struct Query;
#[Object]
impl Query {
    async fn price(&self, net: BigDecimal) -> BigDecimal { net }
}
# #[tokio::main(flavor = "current_thread")]
# async fn main() {
# let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
assert!(schema.execute(r#"{ price(net: "1.5") }"#).await.is_ok());
assert!(schema.execute("{ price(net: 1.5) }").await.is_err());
# }
```

对 `bson`、`smol_str` 或其他 crate 的类型，请编写包装它的标量：

```rust
# extern crate graphql_turbo;
# use graphql_turbo::*;
# struct SmolStr(String);
# impl SmolStr {
#     fn new(text: &str) -> Self { Self(text.to_string()) }
#     fn as_str(&self) -> &str { &self.0 }
# }
struct Text(SmolStr);

#[Scalar]
impl ScalarType for Text {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(text) => Ok(Text(SmolStr::new(text))),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value { Value::from(self.0.as_str()) }
}
```

### 其他类型的错误

特性 `custom-error-conversion` 允许编写 `From<MyError> for Error`。现在所有实现了 `Display` 的类型都能通过 `?` 变成 `Error`。如果需要错误码，请实现 `ErrorExtensions` 并调用 `extend`：

以前：

```rust,ignore
impl From<MyError> for Error {
    fn from(err: MyError) -> Self {
        Error::new(err.to_string()).extend_with(|_, e| e.set("code", "OFFLINE"))
    }
}
```

现在：

```rust
# extern crate graphql_turbo;
# use std::fmt;
use graphql_turbo::{Error, ErrorExtensions, Result};

#[derive(Debug)]
struct MyError;

impl fmt::Display for MyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("offline") }
}

impl ErrorExtensions for MyError {
    fn extend(&self) -> Error {
        Error::new(self.to_string()).extend_with(|_, e| e.set("code", "OFFLINE"))
    }
}

fn load() -> std::result::Result<i32, MyError> { Err(MyError) }

fn resolve() -> Result<i32> { Ok(load().map_err(|err| err.extend())?) }
assert_eq!(resolve().unwrap_err().sent_code(), Some("OFFLINE"));
```

## 从 graphql-turbo 1.0.0 升级

以下是 1.0.0 与 2.0.0 之间的不兼容变化。从 async-graphql 迁移的应用也会遇到其中大部分；带链接的变化在前文有说明。[变更日志](https://github.com/scryer-media/graphql-turbo/blob/main/CHANGELOG.md)中有原因和已修复的问题。

### 编译器会报告的变化

| 以前 | 现在 |
| --- | --- |
| 整个类型的守卫使用字段的参数 | 把守卫放在[拥有该参数的字段](#守卫)上 |
| 任何模式都不能有的名称，例如 `#[graphql(name = "a-b")]` | 现在是宏的错误，以前是 `finish` 的错误。改正名称 |
| `#[Directive]` 和 `#[TypeDirective]` 中有两个同名参数，或参数上有 `key` | 为每个参数使用各自的名称 |
| `Union` 或 `OneofObject` 的变体的类型不是路径 | 用类型别名命名该类型 |
| 使用 `SimpleObject` 且大于 4 GB 的结构体 | 把占用空间的内容放进 `Box` 或 `Vec` |
| `registry::MetaField` 的 `info.field.name`，以及 `MetaInputValue` 和 `MetaEnumValue` 的字段 | `info.field.name()`。`field.tags = tags` 改为 `field.set_tags(tags)`，`field.args.insert(..)` 改为 `field.args_mut().insert(..)`。`compute_complexity` 不能再读取 |
| `MetaType::Object { name, tags, .. }` | `ty.name()` 和 `ty.tags()`。用对应种类的构建器创建类型，例如 `registry::ObjectBuilder`，或取代 `MetaType::scalar` 的 `ScalarBuilder`。`ObjectBuilder::keys` 接受 `Vec` |
| `ContainerType`、`VisitorContext`、`extensions::Extensions` 等只供宏使用的名称 | 已移除。变更日志中有完整列表 |
| 带有公开字段的 `RequestOptions` 和 `MultipartOptions` | 每个字段都有同名的方法。`credential_headers` 和 `preflight_headers` 用 `only_credential_headers` 和 `only_preflight_headers` 设置 |
| `http::parse_query_string(query)` | `http::parse_query_string(query, &options)` |
| 对 `RequestRefusal`、`RequestSource` 或 `ResponseFormat` 使用 `match` | 为其余情况添加一个分支。用 `RequestRefusal::from(error)` 创建拒绝。`Multipart` 带有 `boundary`，因此 `RequestSource` 不再是 `Copy` |
| `http::create_multipart_mixed_stream`、`http::is_accept_multipart_mixed` | [`http::Exchange` 和 `http::accepts_multipart_mixed`](#请求的选项) |
| `GraphQLProtocol`、`GraphQLWebSocket`、`http::WebSocket`、`http::ClientMessage` | [提供 WebSocket 的唯一方式](#提供-websocket-的唯一方式) |
| `GraphQLSubscription` 上的 `on_connection_init`、`on_ping`、`keepalive_timeout`、`max_operations` 等 | [`http::WebSocketOptions`](#一次真实迁移中遇到的问题)，传给 `GraphQLSubscription::options` |
| `WebSocketProtocols::GraphQLWS`、`SubscriptionsTransportWS` | [`GraphqlTransportWs` 和 `GraphqlWs`](#请求的选项)。`from_str` 的错误是 `http::UnknownWebSocketProtocol` |
| `WsMessage::Close(1000, ..)`、`unwrap_text`、`unwrap_close` | [`WsCloseCode`、`into_text` 和 `into_close`](#请求的选项)。新增变体 `Part`、`Ping` 和 `Pong` |
| 只通过 axum 集成的特性 `ws` 得到 `SinkExt` 的 crate | 启用 `futures-util` 的 `sink` |
| 低于 0.8.9 的 `axum` | 0.8 系列的 0.8.9 或更高版本 |
| `jiff` 0.2 | `jiff` 1，其中 `Zoned` 改名为 `ZonedDateTime` |
| 低于 0.3.55 的 `time` | 0.3 系列的 0.3.55 或更高版本 |
| `Tracing::config().with_document(true).with_trace_scalars(true)`、`TracingConfig`、`OpenTelemetry` 的设置方法 | [`with_options(TellOptions::new().with_document(true).with_scalars(true))`](#tracing-扩展) |

### `finish` 会拒绝的内容

| 模式 | 处理 |
| --- | --- |
| 两个同名的 Rust 类型，且路径的写法相同：`DuplicateType` | 用 `#[graphql(name = "..")]` 为其中一个改名 |
| `#[graphql(default = ..)]` 中的数字不属于别名或标量背后的类型：`InvalidDefault` | 写该类型拥有的数字 |
| 字段 `__schema` 或 `__type`，或 `__Type` 这样的类型：`ReservedName` | 使用不以 `__` 开头的名称 |
| 与其他指令同名的指令，例如 `@deprecated`：`Duplicate` | 使用其他名称 |
| `limit_recursive_depth` 大于 32，或 `limit_nested_selections` 大于 128：`LimitTooLarge` | 使用更小的数字，或启用特性 [`grow-stack`](limits.md#更深的请求) |
| 被 `#[TypeDirective]` 的 `validator` 拒绝的值：`InvalidDirectiveArgument` | 在使用该指令的地方改正参数 |
| 超过 65,535 个字段的动态类型：`TooManyFields` | 拆分类型 |
| 动态联合的 `possible_type("Dog!")`，或这样写的接口：`UnknownType` | 只写名称 |

### 不会报错的行为变化

| 变化 | 处理 |
| --- | --- |
| [字段先执行对象的守卫](#守卫)，再执行自己的守卫 | 检查这些守卫，或添加 `skip_object_guard` |
| `#[Subscription]` 的字段在读取参数之前执行守卫 | 无需处理 |
| `process_with` 不再用于默认值和省略的参数 | 按解析函数应得到的形式书写默认值 |
| 不可空的类型给出 `null` 是错误，例如 `JSON!` 的 `Json(None)` | 返回 `Option<Json<T>>` |
| 接口的 `possibleTypes` 按名称排序 | 重新导出内省的结果 |
| [限制更低](limits.md)：响应 64 MiB，输入值和 JSON 中的值各 250,000 个，选择 50,000 个，错误 10,000 个 | 设置客户端需要的数字 |
| 新的限制：文档最多 50,000 个项目，选择集最多嵌套 128 层 | `limit_document_items`、`limit_nested_selections`。把长列表放在变量中发送 |
| `limit_input_values` 计算解析函数同时持有的值 | 用 `limit_complexity` 限制请求的工作量 |
| `Lookahead` 经过的选择在前 1,048,576 个之后计入 `limit_response_bytes` | 如果解析函数查看这么多选择，提高它 |
| 一个请求最多同时有 2,048 个字段和列表项在等待，其余的随后开始 | 如果 `DataLoader` 需要更大的批次，设置 `limit_waiting` |
| 接口上字段的复杂度取各对象中的最大值，缓存控制取最严格的 | 需要时提高 `limit_complexity` |
| 以不同的可执行指令两次选择同一个字段会被拒绝 | 为其中一个使用别名 |
| 多次展开的片段中的字段，在 `Lookahead` 中只出现一次 | 无需处理 |
| `multipart/mixed` 中[各部分的 `payload`](integrations_to_axum.md#订阅) | 从 `payload` 读取结果 |
| 客户端 30 秒不接收内容时 `multipart/mixed` 响应会结束；30 秒没有发送内容时会有一个 `{}` 部分 | `RequestOptions::multipart_response` |
| 来自其他主机的网页的 [WebSocket](#websocket) 会被拒绝，客户端必须回答 `ping` | `WebSocketOptions::origin_policy`、`keepalive_interval` |
| [每个 WebSocket 200 个操作](#websocket)，单帧消息 1 MiB，客户端不接收内容的时间 30 秒 | `max_operations`、`max_frame_size`、`write_timeout` |
| 超过 16 KiB 的 WebSocket 消息分成多个帧发送 | 自己读取帧的客户端需要把它们拼接起来 |
| 在 axum 中，同时列出两种 WebSocket 协议的客户端得到 `graphql-transport-ws` | 只列出其中一种 |
| 不再读取 actix-web 的 `app_data` 中的 `MultipartOptions` | [`RequestOptions::multipart`](#请求的选项) |
| 含有非 ASCII 字符的 `Content-Type` 的状态为 415 | 无需处理 |
| 无法读取的 JSON 的 `BAD_REQUEST` 改为 `INVALID_JSON`，没有完整到达的请求体为 `BODY_NOT_RECEIVED` | 匹配这些错误码 |
| JSON 中的值过多时，`TOO_MANY_INPUT_VALUES` 改为 `TOO_MANY_JSON_VALUES` | 同上 |
| 操作的大小超出限制时，带有扩展 `unit` 的 `TOO_MANY_OPERATIONS` 改为 `OPERATIONS_TOO_LARGE` | 同上 |
| 嵌套过深的文档的 `GRAPHQL_PARSE_FAILED` 改为 `TOO_MANY_NESTED_SELECTIONS` 或 `RECURSION_LIMIT_EXCEEDED`，状态为 422 | 同上 |
| 值不符合类型，或请求体没有完整到达时，错误的文字不同 | 匹配错误码 |
| `UPLOAD_LIMIT_EXCEEDED` 的状态为 413 | 读取错误码 |
| 没有对应根类型的变更的错误码为 `OPERATION_NOT_SUPPORTED` | 无需处理 |
| JSON 中超过 10,000 个值的 `OpaqueCursor` 会被拒绝，其错误是 `connection::OpaqueCursorError` | 无需处理 |
| `Value::Rendered` 不等于 `Value::Binary` | 与列表比较 |
| `Logger` 不写入文档和错误的文字 | `Logger::with_options(TellOptions::new().with_document(true).with_error_messages(true))` |
| `chrono::NaiveDateTime` 的标量由 `NaiveDateTime` 改名为 `LocalDateTime`，不接受闰秒，年份为四位 | 修改客户端变量中的名称 |
| [时间点只有一种文本](#日期只有一种格式)：`chrono` 的类型写作 `Z` 而不是 `+00:00`，`time` 和 `jiff` 的小数部分三位一组，`time::OffsetDateTime` 保留偏移量 | 按 RFC 3339 读取，以上写法都符合它 |
| `time::PrimitiveDateTime` 的小数部分为零时不再写出，以前写作 `.0` | 同上 |

### 动态模式

| 变化 | 处理 |
| --- | --- |
| `Response::data` 是 `Value::Rendered`，订阅的每个事件也是 | 对 `Value::Object` 使用 `match` 之前先调用 `into_tree()` |
| `limit_response_bytes` 计算全部文本 | 需要时提高它 |
| 参数的错误使用静态模式的文字，例如 `Expected input type "Int", found null.` | 匹配错误码 |
| 使用 `disable_introspection` 时，`__schema` 和 `__type` 是这些字段的错误，其余字段照常回答 | 无需处理 |
| 即使禁用内省，`Schema::registry` 和 `Schema::names` 中也有内省的类型 | 忽略以 `__` 开头的名称 |
| 请求中的 `null` 也会调用 `InputValue::process_with` | 接受 `Value::Null` |
| 使用 `ValidationMode::Fast` 时，对象没有的字段为 `null`，不再被省略 | 无需处理 |

读取动态模式响应的程序，以前：

```rust,ignore
let Value::Object(data) = response.data else { panic!() };
```

现在：

```rust
# extern crate graphql_turbo;
# extern crate tokio;
use graphql_turbo::{Value, dynamic::*};

# #[tokio::main(flavor = "current_thread")]
# async fn main() {
let version = Field::new("version", TypeRef::named_nn(TypeRef::STRING), |_| {
    FieldFuture::from_value(Some(Value::from("1.0")))
});
let schema = Schema::build("Query", None, None)
    .register(Object::new("Query").field(version))
    .finish()
    .unwrap();
let response = schema.execute("{ version }").await;
let Ok(Value::Object(data)) = response.data.into_tree() else { panic!() };
assert_eq!(data["version"], Value::from("1.0"));
# }
```

## 保持不变的内容

- `OpaqueCursor` 的游标：客户端保存的游标仍然可以读取。无论使用哪个 JSON 库，新游标的文本都相同。
- 请求格式、批次、multipart 请求协议，以及两种 WebSocket 协议。

## 值得了解的新功能

- [持久化查询](persisted_queries.md)是模式的一部分。`PersistedQueries::Automatic` 让客户端登记查询，`PersistedQueries::Allowlist` 只执行用 `Schema::load_persisted_queries` 载入的清单中的查询。已知的查询不会再次解析或校验。
- [错误的错误码](error_handling.md)：`Error::coded` 为错误设置错误码，`SchemaBuilder::map_errors` 在发送之前处理每个错误一次，可以隐藏内部错误的文字或记录日志。
- `RequestOptions` 和 `MultipartOptions` 把请求的所有限制放在一处，用于 [axum](integrations_to_axum.md) 和 [actix-web](integrations_to_actix_web.md)。
- `Lookahead::on::<T>()` 和 `Lookahead::for_type` 询问对[接口或联合](context.md#接口和联合)中某一个类型选择了什么。不使用它们时，`look_ahead` 仍然对任意类型回答，因此据此加载数据的解析函数可能读取多于请求所需的内容。
- [条件 GET 请求](cache_control.md#条件请求)：设置 `RequestOptions::conditional_get(true)` 后，响应带有 `ETag`，已经有该响应的客户端得到状态 304。
- `Extension::wants` 和 `Extension::has_resolve` 说明哪些字段会通知[扩展](extensions.md)。通知得少的扩展开销也小。
- 特性 `sonic-rs`。无论选择哪个引擎，响应都由本库自己写出，所以差别在于读取：请求体、变量和 JSON 标量。对于读取大量此类内容的服务器可能有好处，对于小的查询差别很小。请用你自己的请求测量。如果 `axum` 启用了特性 `json`，仍会构建 `serde_json`；使用 `actix-web` 时总会构建。
- 特性 `hash-rapidhash` 和 `hash-siphash`。默认是 foldhash，速度快，并且每个进程使用随机种子。如果你的规范要求使用标准库的哈希算法，请选择 `hash-siphash`。

## 检查清单

- [ ] 依赖已改名或设置了别名，构建中没有 crate 仍依赖 `async-graphql`。
- [ ] 写了 `default-features = false` 的地方都启用了 `resolvers`。
- [ ] 接受上传时启用了 `multipart` 或 `tempfile`，提供订阅时启用了 `ws`。
- [ ] 构建没有错误，并在测试中构建了模式。
- [ ] 模式中的每个 `i64`、`u64`、`usize`、`isize` 和 `u32` 都在 32 位范围内，或是 `Long` 这样的标量，或设置了 `int_width`。
- [ ] 客户端的文档在新服务器上执行时没有出现错误码 `GRAPHQL_VALIDATION_FAILED` 或 `BAD_USER_INPUT`。
- [ ] 客户端在状态码不是 200 时也读取响应体，或启用了 `legacy_status`。
- [ ] 上传或使用 `GET` 的客户端会发送预检请求头，并且 CORS 允许它。
- [ ] 上传、JSON 和批次的限制适合你的用途。
- [ ] 如果客户端压缩请求，处理函数前面有解压层。
- [ ] 以前匹配消息的客户端改为匹配 `extensions.code`。
- [ ] 在有守卫的类型中，每个有守卫的字段可以同时要求两者，或者带有 `skip_object_guard`。
- [ ] 实体和扁平化对象的守卫允许正确的请求通过。
- [ ] 需要缓存的字段有最大时间。
- [ ] 重新提交了导出的 SDL，读取它的工具仍能工作。
