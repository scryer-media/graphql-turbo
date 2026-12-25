# 编译时间

本章适用于这样的项目：Schema 是一个单独的 crate，实际工作由其他 crate 完成。

## 其他 crate 的异步方法

如果一个 `async fn` 位于 `impl` 中，编译器会在等待（`.await`）它的 crate 里生成它的代码，并且每一个等待它的 crate 都会重新生成一次。
因此，如果 resolver 等待 `store.user(id)`，`Store::user` 的整个函数体都会被编译到 Schema 所在的 crate 中，而且每次修改 Schema 都要重新编译它。
这是 rustc 的行为，与是否使用本库无关。

不在 `impl` 中的 `pub async fn` 只在它自己的 crate 中编译一次，它所在的模块可以是私有的。所以可以让方法转交给这样的函数：

```rust
# extern crate graphql_turbo;
use std::{collections::HashMap, future::Future};

use graphql_turbo::{dataloader::Loader, *};

pub struct Store;

impl Store {
    /// 由 resolver 调用。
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

    fn load(&self, keys: &[u64]) -> impl Future<Output = Result<HashMap<u64, String>>> + Send {
        body::user_names(keys)
    }
}

/// 只在这个 crate 中编译。
mod body {
    use super::*;

    pub async fn user(_store: &Store, id: u64) -> Result<String> {
        Ok(format!("user {id}"))
    }

    pub async fn signed_in(user: Option<u64>) -> Result<()> {
        user.map(drop).ok_or_else(|| "sign in first".into())
    }

    pub async fn user_names(keys: &[u64]) -> Result<HashMap<u64, String>> {
        Ok(keys.iter().map(|id| (*id, format!("user {id}"))).collect())
    }
}
# fn main() {}
```

如上所示，当 `Guard::check` 和 `Loader::load` 与 Schema 不在同一个 crate 时也是如此。`body` 中的函数必须是 `pub`，私有函数同样会被复制。
返回装箱 future 的方法（类型为 `BoxFuture` 的 `Box::pin(async move { .. })`）也不会被复制。

resolver 本身不需要这样做。本库通过函数指针表调用它们，所以被另一个 crate 合并的 `Object`、`ComplexObject` 或 `Subscription` 不会在那里重新编译。

下表是构建一个有 200 个 resolver 的 Schema 的开销，每个 resolver 等待另一个 crate 的一个方法。单位是十亿条指令，
使用 rustc 1.97.1 在 Apple M5 Max 上进行调试构建：

| 方法                        | Schema 所在的 crate | 方法所在的 crate |
|-----------------------------|--------------------:|-----------------:|
| 是 `async fn`               |                65.4 |              8.4 |
| 转交给 `pub async fn`       |                37.4 |             37.0 |
| 返回装箱的 future           |                36.6 |             38.2 |

这只是把工作从一个 crate 移到另一个 crate。构建是否变短，取决于需要编译什么：

- **只修改了等待方法的 crate**：会变短，省去的是该 crate 不再编译的所有函数体。在上表中是 37.4 而不是 65.4。
  如果 Schema 分成多个 crate，对每一个都成立：修改其中一个，只会重新编译这一个，以及它自己等待的方法。
- **多个 crate 等待同一个方法**：会变短，从零开始的构建也一样，第一个 crate 之后的每个 crate 都省去一个函数体。测试用的 crate 也算一个。
- **从零开始的构建，且每个方法只在一个 crate 中被等待**：不会变短。无论 Schema 分成多少个 crate，总和都不变。
  构建可能更早也可能更晚结束，因为方法要先于依赖它们的 crate 编译。
- **修改了方法所在的 crate**：不会变短，因为依赖它的 crate 都要重新编译。

## 导出 Schema 的程序

只把 SDL 写入文件的程序不需要 resolver。不启用默认特性 `resolvers` 的构建会省略它们，输出的文本相同。
在 Schema 所在的 crate 中传递该特性：

```toml
[features]
default = ["resolvers"]
resolvers = ["graphql-turbo/resolvers"]

[dependencies]
graphql-turbo = { version = "8.0.0", default-features = false, features = ["serde_json"] }
```

```shell
cargo run --bin export-schema --no-default-features > schema.graphql
```

axum 和 actix-web 的集成会启用 `resolvers`；构建中只要有一个 crate 启用它，所有 crate 都会启用。
因此服务器始终包含 resolver，而导出程序不能依赖这些集成。
只有 resolver 使用的 crate 如果是 Schema 的可选依赖，也可以省略。
只有服务器需要的本库特性（例如 `tempfile`）也可以省略：把它们写在 `graphql-turbo/resolvers` 旁边。
crate 文档的 "Writing the schema to a file" 一节有示例。

此时，只有 resolver 使用的内容（例如对象的私有字段）对编译器来说是死代码。如果构建把警告当作错误，请在 Schema 所在的 crate 中允许它：

```rust,ignore
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]
```

## 从零开始的构建

下表是构建本库及其全部依赖的开销，与 `async-graphql` 8.0.0-rc.5 对比，使用 rustc 1.97.1 在 Apple M5 Max 上进行调试构建。
crate 数以 `cargo tree` 的列表为准：

| 依赖                                                   | crate 数 | rustc 运行次数 | 十亿条指令 |
|--------------------------------------------------------|---------:|---------------:|-----------:|
| `async-graphql`，默认特性                              |      103 |            126 |      410.0 |
| `graphql-turbo`，默认特性                              |       33 |             39 |      150.2 |
| `async-graphql` 和 `async-graphql-axum`，用于服务器    |      149 |            183 |      537.3 |
| `graphql-turbo` 和 `graphql-turbo-axum`，用于服务器    |       89 |            106 |      295.4 |

两者的默认特性并不相同：`async-graphql` 的默认特性还包括动态 Schema、GraphiQL 和上传。两个服务器的功能相同：`chrono` 日期、
DataLoader、`tokio`、上传到文件以及 WebSocket。

特性 `sonic-rs` 使读取 JSON 更快，但构建更久：用它代替 `serde_json` 时，默认特性需要 211.8。如果导出 Schema 的程序或测试
不需要它，只在服务器的 crate 中启用它。

## 不要优化宏

Cargo 可以只优化宏以及构建宏所需的 crate，而程序本身保持不变：

```toml
[profile.dev.build-override]
opt-level = 3
```

这很少划算。下表是仓库中 `benches/compile-schema` 的开销，单位是十亿条指令，使用 rustc 1.97.1 在 Apple M5 Max 上进行调试构建：

| 宏       | 从零开始的整个构建 | 其中 Schema 所在的 crate |
|----------|-------------------:|-------------------------:|
| 保持默认 |              230.7 |                     29.9 |
| 优化     |              588.9 |                     29.1 |

该 crate 大约要构建 450 次，才能抵消第一次构建多出的开销。每次都从零开始构建的机器（例如 CI）应当保持默认设置。
只有长期保留 `target` 目录时才可能值得。
