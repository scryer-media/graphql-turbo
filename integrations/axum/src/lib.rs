// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! graphql-turbo integration with Axum
//!
//! Subscriptions over WebSockets need the `ws` feature.
#![forbid(unsafe_code)]
#![allow(clippy::uninlined_format_args)]
#![warn(missing_docs)]

mod extract;
mod options;
mod query;
mod response;
#[cfg(feature = "ws")]
mod socket;
#[cfg(feature = "ws")]
mod subscription;

/// The version of `axum` whose types this crate has in its signatures.
#[doc(no_inline)]
pub use axum;
pub use extract::{GraphQLBatchRequest, GraphQLRequest, rejection};
pub use options::GraphQLOptions;
pub use query::GraphQL;
pub use response::GraphQLResponse;
#[cfg(feature = "ws")]
pub use subscription::{GraphQLProtocol, GraphQLSubscription, GraphQLWebSocket};
