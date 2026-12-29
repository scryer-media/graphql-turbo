// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! graphql-turbo integration with Actix-web
//!
//! Subscriptions over WebSockets need the `ws` feature.
//!
//! # Clients that leave
//!
//! A server that sends responses in parts, as `multipart/mixed`, should set
//! [`HttpServer::h1_allow_half_closed(false)`](actix_web::HttpServer::h1_allow_half_closed).
//! By default, actix-web takes a client that closes its connection for one that still reads,
//! and the operation runs on until the server writes to that connection again. With `false`
//! it ends as soon as the client leaves.
//!
//! Without this setting, the part that is sent when there was nothing else for some time
//! bounds how long that takes: see
//! [`MultipartResponseOptions::keepalive_interval`](graphql_turbo::http::MultipartResponseOptions::keepalive_interval).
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
