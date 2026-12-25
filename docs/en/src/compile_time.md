# Compile time

This is about a schema that is a crate of its own, over other crates that do the work.

## Asynchronous methods of another crate

The compiler makes the code of an `async fn` in the crate that awaits it, if the function is in an `impl`. It does so again
in each crate that awaits it. A resolver that awaits `store.user(id)` therefore has the whole body of `Store::user` compiled
into the crate of the schema, and that body is compiled again whenever the schema changes. This is what rustc does, with or
without this library.

An `async fn` outside of an `impl` that is `pub` is compiled once, in its own crate. The module around it can be private. So
let the method pass on to such a function:

```rust
# extern crate graphql_turbo;
use std::{collections::HashMap, future::Future};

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

    fn load(&self, keys: &[u64]) -> impl Future<Output = Result<HashMap<u64, String>>> + Send {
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

    pub async fn user_names(keys: &[u64]) -> Result<HashMap<u64, String>> {
        Ok(keys.iter().map(|id| (*id, format!("user {id}"))).collect())
    }
}
# fn main() {}
```

The same goes for `Guard::check` and `Loader::load`, as above, when they are in another crate than the schema. The functions in
`body` have to be `pub`: a private one is copied as well. A method that returns a boxed future, such as
`Box::pin(async move { .. })` with the type `BoxFuture`, is not copied either.

The resolvers themselves need none of this. The library calls them through tables of function pointers, so an `Object`,
a `ComplexObject` or a `Subscription` that another crate merges is not compiled again there.

What it takes to build a schema of 200 resolvers that each await a method of another crate, in billions of instructions of
rustc 1.97.1 for a debug build on an Apple M5 Max:

| The methods                    | The crate of the schema | The crate of the methods |
|--------------------------------|------------------------:|-------------------------:|
| are `async fn`                 |                    65.4 |                      8.4 |
| pass on to a `pub async fn`    |                    37.4 |                     37.0 |
| return a boxed future          |                    36.6 |                     38.2 |

This moves work from one crate to another. Whether a build gets shorter depends on what it has to compile:

- **Only the crate that awaits has changed**: it does, by all the bodies that this crate no longer compiles. In the table that
  is 37.4 in place of 65.4. If the schema is split into several crates, this holds for each of them: an edit in one compiles
  that one again, with the methods that it awaits itself.
- **Several crates await the same method**: it does, also from nothing, by one body for each crate after the first. A crate of
  tests counts as one.
- **A build from nothing, where each method is awaited in one crate**: it does not. The sum is the same, however many crates the
  schema is split into. It can end sooner or later, since the methods are compiled before what depends on them.
- **The crate of the methods has changed**: it does not. All that depends on it is compiled again as well.

## A program that exports the schema

A program that only writes the [SDL](sdl_export.md) to a file needs no resolvers. A build without the default feature
`resolvers` leaves them out, and the text is the same. Pass the feature on from the crate of the schema:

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

The integrations with axum and actix-web turn `resolvers` on, and so does every other crate of the build that names it for
all of them. A server therefore always has its resolvers, and the export has to do without the integration. The crates that
only resolvers use can be left out too, when they are optional dependencies of the schema. So can features of this library that
only a server needs, such as `tempfile`: name them next to `graphql-turbo/resolvers`. The documentation of the crate has an example, under "Writing the schema to a file".

What only resolvers use, such as the private fields of an object, is then dead code to the compiler. If warnings are errors
in the build, allow it in the crate of the schema:

```rust,ignore
#![cfg_attr(not(feature = "resolvers"), allow(dead_code, unused_imports))]
```

## A build from nothing

What it takes to build the library and all that it depends on, against version 8.0.0-rc.5 of `async-graphql`, for a debug
build with rustc 1.97.1 on an Apple M5 Max. The crates are what `cargo tree` lists:

| Dependencies                                                         | Crates | Runs of rustc | Billions of instructions |
|----------------------------------------------------------------------|-------:|--------------:|-------------------------:|
| `async-graphql`, default features                                    |    103 |           126 |                    410.0 |
| `graphql-turbo`, default features                                    |     33 |            39 |                    150.2 |
| `async-graphql` and `async-graphql-axum`, for a server               |    149 |           183 |                    537.3 |
| `graphql-turbo` and `graphql-turbo-axum`, for a server               |     89 |           106 |                    295.4 |

The default features are not the same: those of `async-graphql` also have dynamic schemas, GraphiQL and uploads. The two
servers have the same: dates of `chrono`, data loaders, `tokio`, uploads to files and WebSockets.

The feature `sonic-rs` makes reading JSON faster and the build longer: with it in place of `serde_json`, the default features
take 211.8. Where the export of a schema or a test does not need it, activate it only in the crate of the server.

## Do not optimise the macros

Cargo can optimise the macros and what they are built with, and leave the program as it is:

```toml
[profile.dev.build-override]
opt-level = 3
```

This rarely pays. For the schema of `benches/compile-schema` in the repository, in billions of instructions of rustc 1.97.1 for
a debug build on an Apple M5 Max:

| The macros    | All of a build from nothing | Of that, the crate of the schema |
|---------------|----------------------------:|---------------------------------:|
| as they are   |                       230.7 |                             29.9 |
| optimised     |                       588.9 |                             29.1 |

It takes some 450 builds of that crate to make up for the first one. A machine that builds from nothing, as in CI, should keep
the default. It can be worth it where the directory `target` is kept for months.
