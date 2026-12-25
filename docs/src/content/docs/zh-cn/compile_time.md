---
title: 编译时间
---

当模式位于独立的 crate 时，请分别测量两种构建。全新构建包含所有依赖。只修改解析函数后再构建，可以看到模式所在的 crate 需要重新编译哪些内容。

## 其他 crate 的异步方法

当解析函数等待 `store.user(id)` 时，rustc 可能在调用方的 crate 中为这个异步方法生成代码。不同 crate 中的调用方可能会重复编译同一段函数体。具体行为取决于编译器、构建配置和方法签名。

对于较大的方法，可以尝试把实现移到同一 crate 中公开的非泛型 `async fn`，再由方法转发调用。外层模块可以保持私有。这样 rustc 就有机会在定义该函数的 crate 内编译它。

```rust
# extern crate graphql_turbo;
use std::future::Future;

use graphql_turbo::{dataloader::Loader, *};

pub struct Store;

impl Store {
    /// What the resolvers call.
    pub fn user(&self, id: u64) -> impl Future<Output = Result<String>> + Send + '_ {
        body::user(self, id)
    }
}

pub struct SignedIn;

impl Guard for SignedIn {
    fn check(&self, ctx: &Context<'_>) -> impl Future<Output = Result<()>> + Send {
        body::signed_in(ctx.data_opt::<u64>().copied())
    }
}

pub struct UserNames;

impl Loader<u64> for UserNames {
    type Value = String;
    type Error = Error;

    fn load(&self, keys: &[u64]) -> impl Future<Output = Result<Vec<Option<String>>>> + Send {
        body::user_names(keys)
    }
}

/// Compiled in this crate alone.
mod body {
    use super::*;

    pub async fn user(_store: &Store, id: u64) -> Result<String> {
        Ok(format!("user {id}"))
    }

    pub async fn signed_in(user: Option<u64>) -> Result<()> {
        user.map(drop).ok_or_else(|| "sign in first".into())
    }

    pub async fn user_names(keys: &[u64]) -> Result<Vec<Option<String>>> {
        Ok(keys.iter().map(|id| Some(format!("user {id}"))).collect())
    }
}
# fn main() {}
```

同样的写法也适用于 `Guard::check` 和 `Loader::load`。示例中 `body` 内的函数是 `pub`。若能接受额外分配，也可以返回 `BoxFuture`。跨 crate 合并对象时，GraphQL 宏已通过函数指针提供解析函数。

请根据项目的实际开发流程分别测量。

- **只修改模式。** 检查有多少编译工作保留在未变动的依赖中。
- **存在多个调用方。** 计入等待同一方法的集成测试和其他 crate。
- **全新构建。** 移动只有一个调用方的函数体可能改变构建顺序，但总工作量未必减少。
- **修改依赖。** 计入重新构建下游 crate 的开销。

## 导出 Schema 的程序

只把 [SDL](sdl_export.md) 写入文件的程序不需要 resolver。不启用默认特性 `resolvers` 的构建会省略它们，输出的文本相同。
在 Schema 所在的 crate 中传递该特性：

```toml
[features]
default = ["resolvers"]
resolvers = ["graphql-turbo/resolvers", "graphql-turbo/serde_json"]

[dependencies]
graphql-turbo = { version = "8.0.0", default-features = false }
```

```shell
cargo run --bin export-schema --no-default-features > schema.graphql
```

axum 和 actix-web 的集成会启用 `resolvers`；构建中只要有一个 crate 启用它，所有 crate 都会启用。
因此服务器始终包含 resolver，而导出程序不能依赖这些集成。
只有 resolver 使用的 crate 如果是 Schema 的可选依赖，也可以省略。
只有服务器需要的本库特性（例如 `tempfile` 和 JSON 特性）也可以省略：把它们写在 `graphql-turbo/resolvers` 旁边。
执行请求所需的内容（例如 `Schema::execute` 和 `Request`）在这种构建中不存在。
crate 文档的 "Writing the schema to a file" 一节有示例。

这样的构建没有 `graphql_turbo::futures_util`。如果订阅的签名用到 `Stream`，请从 `futures-core` crate 导入，
其余内容只为 resolver 导入：

```rust
# extern crate futures_util as futures_core;
# extern crate graphql_turbo;
use futures_core::Stream;
use graphql_turbo::BoxStream;
#[cfg(feature = "resolvers")]
use graphql_turbo::futures_util::stream::{self, StreamExt};
```

此时，只有 resolver 使用的内容（例如对象的私有字段）对编译器来说是死代码。如果构建把警告当作错误，请在 Schema 所在的 crate 中允许它：

```rust
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]
```

## 从零开始的构建

在使用本库的项目中执行 `cargo tree --locked -e normal,build`，查看当前目标平台和已启用特性对应的依赖。[README](https://github.com/scryer-media/graphql-turbo#crate-features) 列出可选特性。在 macOS 上，可以在本仓库中执行以下命令，按特性组合测量编译器指令数。

```shell
cargo xtask compile-bench features
```

如果只有服务器需要 `sonic-rs`，只在服务器 crate 中启用即可。在导出项目中执行 `cargo tree --locked -e features -i graphql-turbo`，检查导出程序实际启用的特性。

## 不要优化宏

Cargo 可以只优化宏以及构建宏所需的 crate，而程序本身保持不变：

```toml
[profile.dev.build-override]
opt-level = 3
```

这很少划算。宏以及构建宏所需的 crate 的编译时间会长得多，而在调试构建中，宏展开只占编译器处理 Schema 所在 crate 的一小部分。
每次都从零开始构建的机器（例如 CI）应当保持默认设置。只有长期保留 `target` 目录时才可能值得。
