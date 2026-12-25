//! # A GraphQL server library implemented in Rust
//!
//! <div align="center">
//! <!-- CI -->
//! <img src="https://github.com/async-graphql/async-graphql/workflows/CI/badge.svg" />
//! <!-- codecov -->
//! <img src="https://codecov.io/gh/graphql-turbo/graphql-turbo/branch/master/graph/badge.svg" />
//! <!-- Crates version -->
//! <a href="https://crates.io/crates/graphql-turbo">
//! <img src="https://img.shields.io/crates/v/graphql-turbo.svg?style=flat-square"
//! alt="Crates.io version" />
//! </a>
//! <!-- Downloads -->
//! <a href="https://crates.io/crates/graphql-turbo">
//! <img src="https://img.shields.io/crates/d/graphql-turbo.svg?style=flat-square"
//! alt="Download" />
//! </a>
//! <!-- docs.rs docs -->
//! <a href="https://docs.rs/graphql-turbo">
//! <img src="https://img.shields.io/badge/docs-latest-blue.svg?style=flat-square"
//! alt="docs.rs docs" />
//! </a>
//! </div>
//!
//! `unsafe` is denied by default and allowed only in named modules, where every
//! block states why it is sound.
//!
//! ## Documentation
//!
//! * [Book](https://async-graphql.github.io/async-graphql/en/index.html)
//! * [中文文档](https://async-graphql.github.io/async-graphql/zh-CN/index.html)
//! * [Docs](https://docs.rs/graphql-turbo)
//! * [GitHub repository](https://github.com/async-graphql/async-graphql)
//! * [Cargo package](https://crates.io/crates/graphql-turbo)
//! * Minimum supported Rust version: 1.97
//!
//! ## Features
//!
//! * Fully supports async/await
//! * Type safety
//! * Rustfmt friendly (Procedural Macro)
//! * Custom scalars
//! * Minimal overhead
//! * Easy integration ([axum](https://crates.io/crates/axum), [actix-web](https://crates.io/crates/actix-web))
//! * File upload (Multipart request)
//! * Subscriptions (WebSocket transport)
//! * Custom extensions
//! * Apollo Tracing extension
//! * Limit query complexity/depth
//! * Error Extensions
//! * Apollo Federation(v2)
//! * Batch Queries
//! * Persisted queries, registered by clients or from a list
//!
//! ## Crate features
//!
//! This crate offers the following features. Only `serde_json` is activated by
//! default. One of `serde_json` and `sonic-rs` has to be; to build without
//! `serde_json`, turn the default features off and `sonic-rs` on.
//!
//! | feature                        | enables                                                                                                                                                                                       |
//! |:-------------------------------|:----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
//! | **`apollo_tracing`**           | Enable the [Apollo tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.ApolloTracing.html).                                                               |
//! | **`chrono`**                   | Integrate with the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                                         |
//! | **`chrono-tz`**                | Integrate with the [`chrono-tz` crate](https://crates.io/crates/chrono-tz).                                                                                                                   |
//! | **`dataloader`**               | Support [DataLoader](dataloader/struct.DataLoader.html).                                                                                                                                      |
//! | **`decimal`**                  | Integrate with the [`rust_decimal` crate](https://crates.io/crates/rust_decimal).                                                                                                             |
//! | **`dynamic-schema`**           | Support dynamic schema                                                                                                                                                                        |
//! | **`graphiql`**                 | Enables the [GraphiQL IDE](https://github.com/graphql/graphiql) integration                                                                                                                   |
//! | **`hash-rapidhash`**           | Hash with [`rapidhash`](https://crates.io/crates/rapidhash) in the hash tables, instead of with [`foldhash`](https://crates.io/crates/foldhash).                                              |
//! | **`hash-siphash`**             | Hash with the hasher of the standard library in the hash tables, also when `hash-rapidhash` is activated.                                                                                     |
//! | **`jiff`**                     | Integrate with the [`jiff` crate](https://crates.io/crates/jiff).                                                                                                                             |
//! | **`log`**                      | Enable the [Logger extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Logger.html).                                                                              |
//! | **`multipart`**                | Accept [uploaded files](types/struct.Upload.html), and keep them in memory.                                                                                                                   |
//! | **`persisted-queries`**        | Accept the hash of a query in place of its text, with [persisted queries](persisted_queries/index.html).                                                                                      |
//! | **`raw_value`**                | Write a `RawValue` of [`serde_json`](https://crates.io/crates/serde_json) as it is. For other JSON text there is [Rendered::from_json].                                                       |
//! | **`regex`**                    | Support the `regex` validator, with the [`regex` crate](https://crates.io/crates/regex).                                                                                                      |
//! | **`resolvers`**                | Compile the resolvers, and all else that executes a request. Activated by default. A build without it only [writes the schema to a file](#writing-the-schema-to-a-file).                      |
//! | **`secrecy`**                  | Integrate with the [`secrecy` crate](https://crates.io/crates/secrecy).                                                                                                                       |
//! | **`serde_json`**               | Read and write JSON with [`serde_json`](https://crates.io/crates/serde_json), and convert from and to its types. Activated by default.                                                        |
//! | **`sonic-rs`**                 | Read and write JSON with [`sonic-rs`](https://crates.io/crates/sonic-rs), also when `serde_json` is activated.                                                                                |
//! | **`string_number`**            | Enable the [StringNumber](types/struct.StringNumber.html).                                                                                                                                    |
//! | **`time`**                     | Integrate with the [`time` crate](https://github.com/time-rs/time).                                                                                                                           |
//! | **`tracing`**                  | Enable the [Tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Tracing.html).                                                                            |
//! | **`tempfile`**                 | Accept uploaded files, and save them in temporary files. Includes `multipart`.                                                                                                                |
//! | **`uuid`**                     | Integrate with the [`uuid` crate](https://crates.io/crates/uuid).                                                                                                                             |
//! | **`url`**                      | Integrate with the [`url` crate](https://crates.io/crates/url).                                                                                                                               |
//!
//! ### Writing the schema to a file
//!
//! A program that writes [`Schema::sdl`] to a file needs no resolvers. They are not
//! compiled in a build without the default feature `resolvers`. The text is the same.
//! The macros give each resolver an empty body, and leave out guards, validators and
//! complexities. Nor do they name what else only resolvers need: the type of `remote`
//! of an enum, and the functions of `process_with` and of `with` of a derived field.
//! What is in the schema stays, such as `default_with` and the types of fields,
//! arguments and variants.
//!
//! For a type they write what is in the schema and nothing else. There are no `From`
//! impls for the variants of a union or an interface and for the `remote` type of an
//! enum, no methods of an interface, no getters, and a `NewType` does not turn into
//! what it holds. Code outside of the resolvers that uses them needs a
//! `#[cfg(feature = "resolvers")]` too. The same goes for what reads requests and
//! serves them: without the feature, [`http`] has nothing but its `ResponseFormat`.
//!
//! Give your crate a feature of the same name, which the export does without. The
//! crates that only resolvers use can be optional, and are not built then either. A
//! feature of this crate that only a server needs, such as `tempfile`, goes with
//! `resolvers` as well:
//!
//! ```toml
//! [features]
//! default = ["resolvers"]
//! resolvers = ["graphql-turbo/resolvers", "graphql-turbo/tempfile", "dep:app"]
//!
//! [dependencies]
//! graphql-turbo = { version = "8.0.0", default-features = false, features = ["serde_json"] }
//! app = { path = "../app", optional = true }
//! ```
//!
//! ```ignore
//! // Resolvers without their bodies warn of all that these used.
//! #![cfg_attr(not(feature = "resolvers"), allow(unused))]
//!
//! #[cfg(feature = "resolvers")]
//! use app::{App, Settings};
//! // The schema does not depend on what is in a `Json`.
//! #[cfg(not(feature = "resolvers"))]
//! type Settings = ();
//!
//! #[derive(SimpleObject)]
//! struct Row {
//!     raw: Json<Settings>,
//!     #[graphql(skip)]
//!     #[cfg(feature = "resolvers")]
//!     source: Settings,
//! }
//!
//! #[cfg(feature = "resolvers")]
//! impl From<Settings> for Row { /* … */ }
//!
//! #[Object]
//! impl Query {
//!     // Needs no `cfg`, since `App` is only in the body.
//!     async fn rows(&self, ctx: &Context<'_>) -> Result<Vec<Row>> {
//!         Ok(ctx.data::<App>()?.rows().await?.into_iter().map(Row::from).collect())
//!     }
//! }
//! ```
//!
//! ```shell
//! cargo run --bin export-schema --no-default-features > schema.graphql
//! ```
//!
//! What a signature, a field or the default of an argument names has to be there in
//! both. A crate that uses another with resolvers passes the feature on to it. If any
//! crate of the build activates `resolvers` of this one, all of them have resolvers.
//! The integrations with axum and actix-web do, so keep these out of the export.
//!
//! A schema that was built like this answers introspection and refuses everything else
//! with [`ErrorCode::SchemaOnly`]. A server that uses this crate without its default
//! features and without an integration has to activate `resolvers` itself.
//!
//! ### Shorter builds
//!
//! rustc compiles the body of an `async fn` in an `impl` block again in each crate
//! that awaits it, with everything the body uses. When resolvers call the async methods
//! of another crate, this can be most of what their crate compiles. A method that
//! returns the future of a public function, or a boxed one, is compiled once:
//!
//! ```
//! # fn main() {}
//! # pub struct App;
//! impl App {
//!     pub fn count(&self) -> impl Future<Output = u32> + Send + '_ {
//!         methods::count(self)
//!     }
//! }
//!
//! mod methods {
//!     pub async fn count(app: &super::App) -> u32 {
//!         // What the method does.
//! #       1
//!     }
//! }
//! ```
//!
//! ## Integrations
//!
//! * Actix-web [graphql-turbo-actix-web](https://crates.io/crates/graphql-turbo-actix-web)
//! * Axum [graphql-turbo-axum](https://github.com/async-graphql/async-graphql/tree/master/integrations/axum)
//!
//! ## License
//!
//! Licensed under either of
//!
//! * Apache License, Version 2.0, (./LICENSE-APACHE or <http://www.apache.org/licenses/LICENSE-2.0>)
//! * MIT license (./LICENSE-MIT or <http://opensource.org/licenses/MIT>) at
//!   your option.
//!
//! ## References
//!
//! * [GraphQL](https://graphql.org)
//! * [GraphQL Multipart Request](https://github.com/jaydenseric/graphql-multipart-request-spec)
//! * [GraphQL Cursor Connections Specification](https://facebook.github.io/relay/graphql/connections.htm)
//! * [GraphQL over WebSocket Protocol](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
//! * [Apollo Tracing](https://github.com/apollographql/apollo-tracing)
//! * [Apollo Federation](https://www.apollographql.com/docs/apollo-server/federation/introduction)
//!
//! ## Examples
//!
//! All examples are in the [sub-repository](https://github.com/async-graphql/examples), located in the examples directory.
//!
//! **Run an example:**
//!
//! ```shell
//! git submodule update # update the examples repo
//! cd examples && cargo run --bin [name]
//! ```
//!
//! ## Benchmarks
//!
//! Ensure that there is no CPU-heavy process in background!
//!
//! ```shell script
//! cd benchmark
//! cargo bench
//! ```
//!
//! Now a HTML report is available at `benchmark/target/criterion/report`.

// Without `resolvers` nothing calls much of what executes a request. What is worth
// it is left out, and the rest stays as it is.
#![cfg_attr(not(feature = "resolvers"), allow(dead_code))]
#![deny(clippy::all)]
// #![deny(clippy::pedantic)]
#![deny(clippy::inefficient_to_string)]
#![deny(clippy::match_wildcard_for_single_variants)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::similar_names)]
#![allow(clippy::if_not_else)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::needless_pass_by_value)]
#![deny(clippy::redundant_closure_for_method_calls)]
#![allow(clippy::option_if_let_else)]
#![allow(clippy::match_same_arms)]
#![allow(clippy::default_trait_access)]
#![allow(clippy::map_flatten)]
#![allow(clippy::map_unwrap_or)]
#![allow(clippy::explicit_iter_loop)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::unused_self)]
#![allow(clippy::cast_lossless)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::implicit_hasher)]
// #![deny(clippy::nursery)]
#![allow(clippy::use_self)]
#![allow(clippy::missing_const_for_fn)]
#![allow(clippy::needless_borrow)]
#![allow(clippy::future_not_send)]
#![allow(clippy::redundant_pub_crate)]
#![allow(clippy::cognitive_complexity)]
#![allow(clippy::useless_let_if_seq)]
#![allow(clippy::uninlined_format_args)]
#![warn(missing_docs)]
#![allow(clippy::trivially_copy_pass_by_ref)]
#![allow(clippy::upper_case_acronyms)]
#![recursion_limit = "256"]
#![deny(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(any(feature = "serde_json", feature = "sonic-rs")))]
compile_error!("enable the feature `serde_json` or `sonic-rs`: one of them has to read JSON");

#[cfg(feature = "dataloader")]
mod after_poll;
#[doc(hidden)]
pub mod assertions;
mod base;
mod custom_directive;
mod document_cache;
mod echo;
mod error;
mod error_code;
mod error_order;
mod executor;
mod guard;
mod int_width;
mod look_ahead;
mod model;
mod request;
mod response;
mod schema;
mod schema_only;
mod spent;
mod subscription;
mod validation;

pub mod context;
#[cfg(feature = "dataloader")]
#[cfg_attr(docsrs, doc(cfg(feature = "dataloader")))]
pub mod dataloader;
#[cfg(feature = "dynamic-schema")]
#[cfg_attr(docsrs, doc(cfg(feature = "dynamic-schema")))]
pub mod dynamic;
pub mod extensions;
pub mod http;
pub mod persisted_queries;
pub mod resolver_utils;
pub mod runtime;
pub mod types;
#[doc(hidden)]
pub mod validators;

#[doc(hidden)]
pub mod registry;

#[doc(hidden)]
pub use base::{
    ComplexObject, Description, InputObjectType, InputType, InterfaceType, ObjectType,
    OneofObjectType, OutputType, TypeName, UnionType,
};
#[doc(hidden)]
pub use context::ContextSelectionSet;
pub use context::*;
pub use custom_directive::{CustomDirective, CustomDirectiveFactory, TypeDirective};
pub use document_cache::DocumentCacheOptions;
pub(crate) use echo::echo;
#[cfg(feature = "multipart")]
#[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
pub use error::MultipartError;
pub use error::{
    Error, ErrorExtensionValues, ErrorExtensions, InputValueError, InputValueResult,
    ParseRequestError, PathSegment, Result, ResultExt, ServerError, ServerResult,
};
pub use error_code::ErrorCode;
pub use executor::{AnyExecutor, Executor};
pub use extensions::{BoxFuture, ResolveFut};
#[doc(hidden)]
pub use futures_util;
pub use graphql_turbo_parser as parser;
pub use graphql_turbo_value::{
    ConstValue as Value, DeserializerError, Extensions, JsonWriter, Name, Number, Rendered,
    SerializerError, Variables, from_value, hash, json, to_value, value,
};
pub use guard::{Guard, GuardExt};
#[doc(hidden)]
pub use indexmap;
pub use int_width::IntWidth;
pub use look_ahead::Lookahead;
#[doc(no_inline)]
pub use parser::{Pos, Positioned};
pub use registry::{CacheControl, SDLExportOptions, SchemaError};
pub use request::{BatchRequest, Request};
#[doc(no_inline)]
pub use resolver_utils::{ContainerType, EnumType, Output, ScalarType};
pub use response::{BatchResponse, Response};
pub use schema::{IntrospectionMode, Schema, SchemaBuilder, SchemaEnv};
#[doc(hidden)]
pub use subscription::SubscriptionType;
pub use types::*;
pub use validation::{ValidationMode, ValidationResult, VisitorContext};
pub use validators::CustomValidator;

/// An alias of [graphql_turbo::Error](struct.Error.html). Present for backward
/// compatibility reasons.
pub type FieldError = Error;

/// An alias of [graphql_turbo::Result](type.Result.html). Present for backward
/// compatibility reasons.
pub type FieldResult<T> = Result<T>;

#[doc = include_str!("docs/complex_object.md")]
pub use graphql_turbo_derive::ComplexObject;
#[doc = include_str!("docs/description.md")]
pub use graphql_turbo_derive::Description;
#[doc = include_str!("docs/directive.md")]
pub use graphql_turbo_derive::Directive;
#[doc = include_str!("docs/enum.md")]
pub use graphql_turbo_derive::Enum;
#[doc = include_str!("docs/input_object.md")]
pub use graphql_turbo_derive::InputObject;
#[doc = include_str!("docs/interface.md")]
pub use graphql_turbo_derive::Interface;
#[doc = include_str!("docs/merged_object.md")]
pub use graphql_turbo_derive::MergedObject;
#[doc = include_str!("docs/merged_subscription.md")]
pub use graphql_turbo_derive::MergedSubscription;
#[doc = include_str!("docs/newtype.md")]
pub use graphql_turbo_derive::NewType;
#[doc = include_str!("docs/object.md")]
pub use graphql_turbo_derive::Object;
#[doc = include_str!("docs/oneof_object.md")]
pub use graphql_turbo_derive::OneofObject;
#[doc = include_str!("docs/scalar.md")]
pub use graphql_turbo_derive::Scalar;
#[doc = include_str!("docs/simple_object.md")]
pub use graphql_turbo_derive::SimpleObject;
#[doc = include_str!("docs/subscription.md")]
pub use graphql_turbo_derive::Subscription;
pub use graphql_turbo_derive::TypeDirective;
#[doc = include_str!("docs/union.md")]
pub use graphql_turbo_derive::Union;
