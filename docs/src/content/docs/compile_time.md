---
title: Compile time
---

When your schema lives in its own crate, measure two builds separately. A clean build includes every dependency. Rebuilding after editing a resolver shows what the schema crate compiles again.

## Asynchronous methods of another crate

When a resolver awaits `store.user(id)`, rustc can generate code for the async method in the calling crate. Several callers in different crates can end up compiling the same body. The details depend on the compiler, the build profile and the method's signature.

For a large method, try forwarding to a public, non-generic `async fn` in the crate that owns the implementation. The surrounding module can stay private. This gives rustc a separate function to compile in that crate.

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

Keep the functions in `body` public even though the module is private. With rustc 1.97.1 in a debug build, making the helper `pub(super)` moved code generation for the async body back into the calling crate. The same forwarding pattern applies to `Guard::check` and `Loader::load`. Another option is to return a `BoxFuture` when the allocation is acceptable. The GraphQL macros already expose resolvers through function pointers when you merge objects across crates.

The benefit depends on which crates Cargo rebuilds. Measure these cases separately.

- **Only the schema changes.** The dependency keeps the compiled body. Rebuilding the schema can take less work because it only needs the call.
- **Several crates await the same method.** Compiling the body once in the dependency can avoid one copy per additional caller crate, even on a clean build. Include integration test crates in this count.
- **A clean build with one caller crate.** The body still compiles once. Moving it changes the build order, so elapsed time can go either way.
- **The dependency changes.** Cargo may rebuild both the dependency and its callers. Moving the body alone gives no reason to expect a shorter rebuild.

## A program that exports the schema

A program that only writes the [SDL](sdl_export.md) to a file needs no resolvers. A build without the default feature
`resolvers` leaves them out, and the text is the same. Pass the feature on from the crate of the schema:

```toml
[features]
default = ["resolvers"]
resolvers = ["graphql-turbo/resolvers", "graphql-turbo/serde_json"]

[dependencies]
graphql-turbo = { version = "1.0.0", default-features = false }
```

```shell
cargo run --bin export-schema --no-default-features > schema.graphql
```

The integrations with axum and actix-web turn `resolvers` on, and so does every other crate of the build that names it for
all of them. A server therefore always has its resolvers, and the export has to do without the integration. The crates that
only resolvers use can be left out too, when they are optional dependencies of the schema. So can features of this library that
only a server needs, such as `tempfile` and the one for JSON: name them next to `graphql-turbo/resolvers`. What executes a
request, such as `Schema::execute` and `Request`, is not there in such a build. The documentation of the crate has an example, under "Writing the schema to a file".

`graphql_turbo::futures_util` is not in such a build. A subscription whose signatures name `Stream` takes it
from the crate `futures-core`, and imports the rest for its resolvers alone:

```rust
# extern crate futures_util as futures_core;
# extern crate graphql_turbo;
use futures_core::Stream;
use graphql_turbo::BoxStream;
#[cfg(feature = "resolvers")]
use graphql_turbo::futures_util::stream::{self, StreamExt};
```

What only resolvers use, such as the private fields of an object, is then dead code to the compiler. If warnings are errors
in the build, allow it in the crate of the schema:

```rust
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]
```

## A build from nothing

With the repository's lockfile and default features on `aarch64-apple-darwin`, the dependency tree contains 32 distinct packages including `graphql-turbo`. Run `cargo tree --locked -p graphql-turbo -e normal,build` to inspect the tree for your target. Count each package and version once, even if it appears under several parents.

The [README](https://github.com/scryer-media/graphql-turbo#crate-features) lists feature options. On macOS, run this command in the repository to measure compiler instructions by feature set.

```shell
cargo xtask compile-bench features
```

If only the server needs `sonic-rs`, enable it in the server crate. Check which features the exporter actually builds with `cargo tree --locked -e features -i graphql-turbo` in the export project.

## Do not optimise the macros

Cargo can optimise the macros and what they are built with, and leave the program as it is:

```toml
[profile.dev.build-override]
opt-level = 3
```

This rarely pays. The macros and the crates they are built with then take far longer to compile, and an expansion in a debug build
is a small part of what the compiler does for the crate of a schema. A machine that builds from nothing, as in CI, should keep the
default. It can be worth it where the directory `target` is kept for months.
