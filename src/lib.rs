// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! # A GraphQL server library implemented in Rust
//!
//! <div align="center">
//! <!-- CI -->
//! <img src="https://github.com/scryer-media/graphql-turbo/actions/workflows/ci.yml/badge.svg" />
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
//! * [Book](https://github.com/scryer-media/graphql-turbo/blob/main/docs/src/content/docs/index.md)
//! * [Docs](https://docs.rs/graphql-turbo)
//! * [GitHub repository](https://github.com/scryer-media/graphql-turbo)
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
//! This crate offers the following features. Only `resolvers`, `serde_json` and
//! `sonic-rs` are activated by default. With `resolvers`, one of `serde_json` and
//! `sonic-rs` has to be; to build without `serde_json`, turn the default features off,
//! and `resolvers` and `sonic-rs` on. With both, sonic-rs reads and writes JSON, and
//! `serde_json` does on a target with 32 bits.
//!
//! | feature                        | enables                                                                                                                                                                                       |
//! |:-------------------------------|:----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
//! | **`apollo_tracing`**           | Enable the [Apollo tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.ApolloTracing.html).                                                               |
//! | **`big-numbers`**              | The scalars `BigInt` and `BigDecimal`, exact numbers of any size.                                                                                                                             |
//! | **`bytes`**                    | The `Bytes` of the [`bytes` crate](https://crates.io/crates/bytes) as the scalar `Bytes`, and in `Value::Binary`. `resolvers` activates it.                                                   |
//! | **`chrono`**                   | The types of the [`chrono` crate](https://crates.io/crates/chrono), which is no longer maintained. New types are added for `time` and `jiff` only.                                            |
//! | **`chrono-duration`**          | The durations of the [`chrono` crate](https://crates.io/crates/chrono).                                                                                                                       |
//! | **`chrono-local`**             | The scalar for `chrono::DateTime<Local>` in a build without `resolvers`, which has it anyway. It needs the clock of `chrono`.                                                                 |
//! | **`chrono-tz`**                | The time zones of the [`chrono-tz` crate](https://crates.io/crates/chrono-tz), which is no longer maintained.                                                                                 |
//! | **`dataloader`**               | Support [DataLoader](dataloader/struct.DataLoader.html).                                                                                                                                      |
//! | **`decimal`**                  | Integrate with the [`rust_decimal` crate](https://crates.io/crates/rust_decimal).                                                                                                             |
//! | **`dynamic-schema`**           | Support dynamic schema. Activates `resolvers`.                                                                                                                                                |
//! | **`graphiql`**                 | Enables the [GraphiQL IDE](https://github.com/graphql/graphiql) integration                                                                                                                   |
//! | **`grow-stack`**               | Add to the stack for a request that is nested deep, so that `limit_recursive_depth` can be up to 256. Needs a C compiler.                                                                     |
//! | **`hash-rapidhash`**           | Hash with [`rapidhash`](https://crates.io/crates/rapidhash) in the hash tables, instead of with [`foldhash`](https://crates.io/crates/foldhash).                                              |
//! | **`hash-siphash`**             | Hash with the hasher of the standard library in the hash tables, also when `hash-rapidhash` is activated.                                                                                     |
//! | **`incremental-delivery`**     | `@defer` and `@stream` for queries and mutations, after a draft of the specification. Activates `resolvers`.                                                                                  |
//! | **`jiff`**                     | The dates, times, durations and time zones of the [`jiff` crate](https://crates.io/crates/jiff), version 1.                                                                                   |
//! | **`log`**                      | Enable the [Logger extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Logger.html).                                                                              |
//! | **`multipart`**                | Accept [uploaded files](types/struct.Upload.html), and keep them in memory.                                                                                                                   |
//! | **`persisted-queries`**        | Accept the hash of a query in place of its text, with [persisted queries](persisted_queries/index.html).                                                                                      |
//! | **`raw_value`**                | Write a `RawValue` of [`serde_json`](https://crates.io/crates/serde_json) as it is. For other JSON text there is [Rendered::from_json].                                                       |
//! | **`regex`**                    | Support the `regex` validator, with the [`regex` crate](https://crates.io/crates/regex).                                                                                                      |
//! | **`resolvers`**                | Compile the resolvers, and all else that executes a request. Activated by default. A build without it only [writes the schema to a file](#writing-the-schema-to-a-file).                      |
//! | **`secrecy`**                  | Integrate with the [`secrecy` crate](https://crates.io/crates/secrecy).                                                                                                                       |
//! | **`serde_json`**               | Read and write JSON with [`serde_json`](https://crates.io/crates/serde_json), and convert from and to its types. Activated by default.                                                        |
//! | **`shared-subscriptions`**     | Resolve the events of a subscription once for all [subscribers that ask for the same](shared_subscriptions/index.html).                                                                       |
//! | **`sonic-rs`**                 | Read and write JSON with [`sonic-rs`](https://crates.io/crates/sonic-rs), also when `serde_json` is activated. Activated by default.                                                          |
//! | **`string_number`**            | Enable the [StringNumber](types/struct.StringNumber.html).                                                                                                                                    |
//! | **`time`**                     | The dates, times and durations of the [`time` crate](https://github.com/time-rs/time), version 0.3.                                                                                           |
//! | **`tokio`**                    | Provide the spawner and the timer for [`tokio`](https://crates.io/crates/tokio). The integration crates activate it.                                                                          |
//! | **`tracing`**                  | Enable the [Tracing extension](https://docs.rs/graphql-turbo/latest/graphql_turbo/extensions/struct.Tracing.html).                                                                            |
//! | **`tempfile`**                 | Accept uploaded files, and save them in temporary files. Includes `multipart`.                                                                                                                |
//! | **`uuid`**                     | Integrate with the [`uuid` crate](https://crates.io/crates/uuid).                                                                                                                             |
//! | **`url`**                      | Integrate with the [`url` crate](https://crates.io/crates/url).                                                                                                                               |
//!
//! With `grow-stack`, a request panics if the system cannot give another stack segment.
//! Where it commits memory strictly, or limits the address space of the process tightly,
//! allow for 8 MiB per worker thread.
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
//! `#[cfg(feature = "resolvers")]` too. The same goes for all that reads, executes and
//! answers requests, which is not there: `Schema::execute`, [`Request`], [`Response`],
//! [`Executor`], [`extensions`], [`http`] and introspection.
//!
//! Give your crate a feature of the same name, which the export does without. The
//! crates that only resolvers use can be optional, and are not built then either. A
//! feature of this crate that only a server needs, such as `tempfile`, goes with
//! `resolvers` as well. So does the one for JSON, `serde_json` or `sonic-rs`, which the
//! schema does not need:
//!
//! ```toml
//! [features]
//! default = ["resolvers"]
//! resolvers = [
//!     "graphql-turbo/resolvers",
//!     "graphql-turbo/serde_json",
//!     "graphql-turbo/tempfile",
//!     "dep:app",
//! ]
//!
//! [dependencies]
//! graphql-turbo = { version = "2.0.0", default-features = false }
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
//! Such a build has no `futures-util` either, so there is no `graphql_turbo::futures_util`.
//! A subscription whose signatures name `Stream` takes it from
//! [`futures-core`](https://crates.io/crates/futures-core), which is small and has the
//! same one. [`BoxStream`] is there in both. Import what only its resolvers call under
//! `#[cfg(feature = "resolvers")]`.
//!
//! A schema that was built like this executes nothing. A server that uses this crate
//! without its default features and without an integration has to activate `resolvers`
//! itself.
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
//! * Axum [graphql-turbo-axum](https://github.com/scryer-media/graphql-turbo/tree/main/integrations/axum)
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
//! * [GraphQL Cursor Connections Specification](https://relay.dev/graphql/connections.htm)
//! * [GraphQL over WebSocket Protocol](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md), and
//!   [the older one](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
//! * [Apollo Tracing](https://github.com/apollographql/apollo-tracing)
//! * [Apollo Federation](https://www.apollographql.com/docs/apollo-server/federation/introduction)

// Without `resolvers` nothing calls what executes a request. Most of that is left out, and
// what is in one file with the description of the schema stays as it is.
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

#[cfg(all(
    feature = "resolvers",
    not(any(feature = "serde_json", feature = "sonic-rs"))
))]
compile_error!("enable the feature `serde_json` or `sonic-rs`: one of them has to read JSON");

#[cfg(all(
    feature = "resolvers",
    target_arch = "x86",
    feature = "sonic-rs",
    not(feature = "serde_json")
))]
compile_error!("enable the feature `serde_json`: sonic-rs has no code for x86 with 32 bits");

#[cfg(feature = "dataloader")]
mod after_poll;
#[cfg(feature = "resolvers")]
mod apart;
#[allow(missing_docs)]
mod assertions;
mod base;
#[cfg(all(test, feature = "resolvers"))]
mod book;
#[cfg(feature = "resolvers")]
mod budget;
#[cfg(not(feature = "resolvers"))]
#[path = "schema_only/budget.rs"]
mod budget;
mod by_name;
mod custom_directive;
#[cfg(feature = "resolvers")]
mod document_cache;
mod echo;
mod error;
mod error_code;
#[cfg(feature = "resolvers")]
mod error_order;
#[cfg(feature = "resolvers")]
mod executor;
#[cfg(feature = "resolvers")]
mod hex;
mod int_width;
#[cfg(feature = "resolvers")]
mod introspection;
mod limit_table;
#[cfg(feature = "resolvers")]
mod look_ahead;
#[cfg(not(feature = "resolvers"))]
#[path = "schema_only/look_ahead.rs"]
mod look_ahead;
mod members;
#[cfg(feature = "resolvers")]
mod merged_fields;
mod misfit;
mod model;
#[cfg(feature = "resolvers")]
mod request;
#[cfg(feature = "resolvers")]
mod response;
#[cfg(feature = "resolvers")]
mod response_stream;
mod schema;
mod schema_only;
mod subscription;
#[cfg(feature = "resolvers")]
mod validation;
#[cfg(not(feature = "resolvers"))]
#[path = "schema_only/validation.rs"]
mod validation;

#[cfg(feature = "resolvers")]
pub mod context;
#[cfg(not(feature = "resolvers"))]
#[path = "schema_only/context.rs"]
pub mod context;
#[cfg(feature = "dataloader")]
#[cfg_attr(docsrs, doc(cfg(feature = "dataloader")))]
pub mod dataloader;
#[cfg(feature = "incremental-delivery")]
#[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
pub mod delivery;
#[cfg(feature = "dynamic-schema")]
#[cfg_attr(docsrs, doc(cfg(feature = "dynamic-schema")))]
pub mod dynamic;
#[cfg(feature = "resolvers")]
pub mod extensions;
pub mod guard;
#[cfg(feature = "resolvers")]
pub mod http;
#[cfg(feature = "resolvers")]
pub mod persisted_queries;
#[allow(missing_docs)]
pub mod registry;
#[cfg(feature = "resolvers")]
pub mod resolver_utils;
#[cfg(not(feature = "resolvers"))]
#[path = "schema_only/resolver_utils.rs"]
pub mod resolver_utils;
#[cfg(any(feature = "resolvers", feature = "dataloader"))]
pub mod runtime;
#[cfg(feature = "shared-subscriptions")]
#[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
pub mod shared_subscriptions;
pub mod types;
pub mod validators;

/// What the code that the macros write names of this crate. It is no part of the API and
/// may change with every release.
#[doc(hidden)]
#[allow(missing_docs)]
pub mod __private {
    pub use graphql_turbo_value::__private::{map, map_for, set};

    pub use crate::{
        base::{ComplexObject, HasComplex},
        registry::macros::*,
        resolver_utils::macros::*,
        validators::limits::{Bound, Limit},
    };

    pub mod assertions {
        pub use crate::assertions::*;
    }

    /// The validators for text that is lent.
    pub mod borrowed {
        pub use crate::validators::borrowed::*;
    }
}

#[doc(hidden)]
pub use base::{
    Description, InputObjectType, InputType, InterfaceType, ObjectType, OneofObjectType,
    OutputType, TypeName, UnionType,
};
pub use context::*;
pub use custom_directive::{BoxFuture, ResolveFut};
pub use custom_directive::{CustomDirective, CustomDirectiveFactory, TypeDirective};
#[cfg(feature = "resolvers")]
pub use document_cache::DocumentCacheOptions;
pub(crate) use echo::echo;
#[cfg(all(feature = "resolvers", feature = "multipart"))]
#[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
pub use error::MultipartError;
#[cfg(feature = "resolvers")]
pub use error::ParseRequestError;
pub use error::{
    Error, ErrorExtensionValues, ErrorExtensions, InputValueError, InputValueResult, PathSegment,
    Result, ResultExt, ServerError, ServerResult, StdError,
};
pub use error_code::{ErrorCode, LimitKind};
#[cfg(feature = "resolvers")]
pub use executor::{AnyExecutor, Executor};
pub use futures_core::stream::BoxStream;
#[cfg(feature = "resolvers")]
#[doc(hidden)]
pub use futures_util;
pub use graphql_turbo_parser as parser;
#[cfg(feature = "resolvers")]
pub use graphql_turbo_value::JsonWriter;
pub use graphql_turbo_value::{
    ConstValue, ConstValue as Value, DeserializerError, Extensions, Name, Number, ParseNumberError,
    SerializerError, Variables, from_value, hash, to_value, value,
};
#[cfg(any(feature = "serde_json", feature = "sonic-rs"))]
pub use graphql_turbo_value::{Rendered, json};
#[doc(no_inline)]
pub use guard::{Guard, GuardExt};
#[doc(hidden)]
pub use indexmap;
pub use int_width::IntWidth;
pub use look_ahead::Lookahead;
#[doc(no_inline)]
pub use parser::{Pos, Positioned};
pub use registry::{CacheControl, FederationVersion, SDLExportOptions, SchemaError};
#[cfg(feature = "resolvers")]
pub use request::{BatchRequest, Request};
#[doc(no_inline)]
pub use resolver_utils::{EnumType, Output, ScalarType};
#[cfg(feature = "resolvers")]
pub use response::{BatchResponse, Response};
pub use schema::{IntrospectionMode, Schema, SchemaBuilder, SchemaEnv};
#[cfg(not(feature = "resolvers"))]
pub use schema_only::json_writer::JsonWriter;
#[doc(hidden)]
pub use subscription::SubscriptionType;
pub use types::*;
#[cfg(feature = "resolvers")]
pub use validation::ValidationResult;
#[cfg(feature = "resolvers")]
pub(crate) use validation::VisitorContext;
pub use validation::{LimitMode, ValidationMode};
pub use validators::CustomValidator;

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
