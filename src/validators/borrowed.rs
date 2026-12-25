// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The validators of strings for text that a resolver borrows from the request.
//! To clients it is a `String`, and so it is in the errors.

use super::length::{self, Unit};
use crate::InputValueError;

type Checked = Result<(), InputValueError<String>>;

pub fn max_length(value: &str, len: usize) -> Checked {
    length::at_most(Unit::Bytes, value.len(), len)
}

pub fn min_length(value: &str, len: usize) -> Checked {
    length::at_least(Unit::Bytes, value.len(), len)
}

pub fn chars_max_length(value: &str, len: usize) -> Checked {
    length::at_most_chars(value, len)
}

pub fn chars_min_length(value: &str, len: usize) -> Checked {
    length::at_least(Unit::Chars, value.chars().count(), len)
}

#[cfg(feature = "regex")]
pub fn regex(value: &str, pattern: &super::Pattern) -> Checked {
    pattern
        .check(value, <String as crate::InputType>::type_name)
        .map_err(InputValueError::from_parts)
}
