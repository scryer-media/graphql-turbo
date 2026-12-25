// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! graphql-turbo integration with Actix-web
//!
//! Subscriptions over WebSockets need the `ws` feature.
#![forbid(unsafe_code)]
#![allow(clippy::upper_case_acronyms)]
#![warn(missing_docs)]

mod handler;
mod request;
#[cfg(feature = "ws")]
mod subscription;

/// The version of `actix-web` whose types this crate has in its signatures.
#[doc(no_inline)]
pub use actix_web;
pub use handler::GraphQL;
pub use request::{GraphQLBatchRequest, GraphQLRequest, GraphQLResponse};
#[cfg(feature = "ws")]
pub use subscription::GraphQLSubscription;
