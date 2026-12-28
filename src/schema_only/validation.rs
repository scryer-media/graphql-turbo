// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the schema itself needs of the validation.

use std::convert::Infallible;

#[path = "../validation/limits.rs"]
mod limits;
#[path = "../validation/utils.rs"]
mod utils;

pub(crate) use limits::{Limits, PerMode};
pub use limits::{LimitMode, ValidationMode};
pub(crate) use utils::invalid_default;

/// What the complexity of a field is worked out from, of which there is never one.
pub struct VisitorContext<'a>(#[allow(dead_code)] &'a Infallible);
