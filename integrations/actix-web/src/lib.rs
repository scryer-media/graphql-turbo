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

pub use handler::GraphQL;
pub use request::{GraphQLBatchRequest, GraphQLRequest, GraphQLResponse};
#[cfg(feature = "ws")]
pub use subscription::GraphQLSubscription;
