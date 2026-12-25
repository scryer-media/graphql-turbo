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

只有一个 Schema 时总和不变。变短的是只修改了 Schema 的构建，因为不再需要编译这些方法。如果还有第二个 crate 等待它们（例如测试用的 crate），总和也会减少。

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
crate 文档的 "Writing the schema to a file" 一节有示例。
