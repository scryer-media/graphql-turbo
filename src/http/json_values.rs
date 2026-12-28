// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many values the JSON of a request has.
//!
//! A value takes far more memory than its text: `[]` is two bytes of JSON, and a value
//! that has a place in a list and a size. So the length of a text says little about what
//! it takes to read it.

/// How many values the JSON of a request may have if nothing else is set.
pub(crate) const MAX_JSON_VALUES: usize = 1_000_000;

/// Whether a text of JSON has more than `max` values, for one that is read by what has no
/// such limit.
pub(crate) use graphql_turbo_value::json::has_more_values;
