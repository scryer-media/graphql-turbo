// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A parser for GraphQL. Used in the [`graphql-turbo`](https://crates.io/crates/graphql-turbo)
//! crate.
//!
//! [`parse_query`] reads executable documents and [`parse_schema`] documents of the type system, as
//! the [September 2026 edition](https://spec.graphql.org/September2026/) of the specification has them.
#![warn(missing_docs)]
#![allow(clippy::unnecessary_wraps)]
#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::uninlined_format_args)]
#![forbid(unsafe_code)]

/// The values of a document: [`Value`] of one that may have variables, which is what the
/// arguments of a [`types::Field`] have, and [`ConstValue`] of one that has none.
#[doc(no_inline)]
pub use graphql_turbo_value::{ConstValue, Name, Value};

pub use error::{Error, ErrorPositions, Expected, Result, SyntaxError};
pub use parse::{
    ItemBudget, MAX_NESTED_SELECTIONS, parse_const_value, parse_query, parse_query_within,
    parse_schema,
};
pub use pos::{Pos, Positioned};
pub use stack::STACK_GROWS;

pub mod types;

mod error;
mod parse;
mod pos;
mod stack;

/// What `graphql-turbo` and the macros of this crate use of it. It is no part of the API
/// and may change with every release.
#[doc(hidden)]
#[allow(missing_docs)]
pub mod __private {
    #[cfg(all(feature = "grow-stack", not(target_family = "wasm")))]
    pub use crate::stack::grown;

    pub mod plan {
        pub use crate::types::plan::*;
    }
}
