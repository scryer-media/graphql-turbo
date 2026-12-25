// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::ops::Deref;

use super::{Message, Text, refuse};
use crate::{ErrorCode, InputType, InputValueError, error::InputErrorParts};

/// What is counted.
#[derive(Clone, Copy)]
pub(super) enum Unit {
    Bytes,
    Chars,
    Items,
}

/// On which side of its limit the count is.
#[derive(Clone, Copy)]
pub(super) enum Wrong {
    Above,
    Below,
}

#[cold]
#[inline(never)]
pub(super) fn wrong_length(
    unit: Unit,
    wrong: Wrong,
    actual: usize,
    limit: usize,
    type_name: super::TypeName,
) -> Box<InputErrorParts> {
    let code = match (unit, wrong) {
        (Unit::Bytes | Unit::Chars, Wrong::Above) => ErrorCode::ValueTooLong,
        (Unit::Bytes | Unit::Chars, Wrong::Below) => ErrorCode::ValueTooShort,
        (Unit::Items, Wrong::Above) => ErrorCode::TooManyItems,
        (Unit::Items, Wrong::Below) => ErrorCode::TooFewItems,
    };
    let (what, unit) = match unit {
        Unit::Bytes => ("string", Some("BYTES")),
        Unit::Chars => ("chars", Some("CHARACTERS")),
        Unit::Items => ("value", None),
    };
    let words = match wrong {
        Wrong::Above => "less",
        Wrong::Below => "greater",
    };
    let facts = [
        Some(("limit", limit.into())),
        Some(("actual", actual.into())),
        unit.map(|unit| ("unit", unit.into())),
    ];
    refuse(
        type_name,
        code,
        Message::Value(
            &format_args!("the {what} length is "),
            &actual,
            &format_args!(", must be {words} than or equal to {limit}"),
        ),
        facts.into_iter().flatten(),
    )
}

pub(super) fn at_most<T: InputType>(
    unit: Unit,
    actual: usize,
    limit: usize,
) -> Result<(), InputValueError<T>> {
    if actual <= limit {
        return Ok(());
    }
    let parts = wrong_length(unit, Wrong::Above, actual, limit, T::type_name);
    Err(InputValueError::from_parts(parts))
}

pub(super) fn at_least<T: InputType>(
    unit: Unit,
    actual: usize,
    limit: usize,
) -> Result<(), InputValueError<T>> {
    if actual >= limit {
        return Ok(());
    }
    let parts = wrong_length(unit, Wrong::Below, actual, limit, T::type_name);
    Err(InputValueError::from_parts(parts))
}

pub(super) fn at_most_chars<T: InputType>(
    value: &str,
    limit: usize,
) -> Result<(), InputValueError<T>> {
    // There are no more characters than bytes.
    if value.len() <= limit {
        return Ok(());
    }
    at_most(Unit::Chars, value.chars().count(), limit)
}

/// Checks that a string has no more than `len` bytes of UTF-8.
///
/// # Errors
///
/// [`ErrorCode::ValueTooLong`] if it has more.
pub fn max_length<T: Text<Kind>, Kind>(value: &T, len: usize) -> Result<(), InputValueError<T>> {
    at_most(Unit::Bytes, value.text().len(), len)
}

/// Checks that a string has no fewer than `len` bytes of UTF-8.
///
/// # Errors
///
/// [`ErrorCode::ValueTooShort`] if it has fewer.
pub fn min_length<T: Text<Kind>, Kind>(value: &T, len: usize) -> Result<(), InputValueError<T>> {
    at_least(Unit::Bytes, value.text().len(), len)
}

/// Checks that a string has no more than `len` characters.
///
/// # Errors
///
/// [`ErrorCode::ValueTooLong`] if it has more.
pub fn chars_max_length<T: Text<Kind>, Kind>(
    value: &T,
    len: usize,
) -> Result<(), InputValueError<T>> {
    at_most_chars(value.text(), len)
}

/// Checks that a string has no fewer than `len` characters.
///
/// # Errors
///
/// [`ErrorCode::ValueTooShort`] if it has fewer.
pub fn chars_min_length<T: Text<Kind>, Kind>(
    value: &T,
    len: usize,
) -> Result<(), InputValueError<T>> {
    at_least(Unit::Chars, value.text().chars().count(), len)
}

/// Checks that a list has no more than `len` items.
///
/// # Errors
///
/// [`ErrorCode::TooManyItems`] if it has more.
pub fn max_items<T: Deref<Target = [E]> + InputType, E>(
    value: &T,
    len: usize,
) -> Result<(), InputValueError<T>> {
    at_most(Unit::Items, value.deref().len(), len)
}

/// Checks that a list has no fewer than `len` items.
///
/// # Errors
///
/// [`ErrorCode::TooFewItems`] if it has fewer.
pub fn min_items<T: Deref<Target = [E]> + InputType, E>(
    value: &T,
    len: usize,
) -> Result<(), InputValueError<T>> {
    at_least(Unit::Items, value.deref().len(), len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_characters() {
        let text = "aé€".to_string();
        assert!(max_length(&text, 6).is_ok());
        assert!(max_length(&text, 5).is_err());
        assert!(min_length(&text, 6).is_ok());
        assert!(min_length(&text, 7).is_err());
        assert!(chars_max_length(&text, 3).is_ok());
        assert!(chars_max_length(&text, 2).is_err());
        assert!(chars_min_length(&text, 3).is_ok());
        assert!(chars_min_length(&text, 4).is_err());
    }

    #[test]
    fn items() {
        assert!(max_items(&vec![1, 2], 2).is_ok());
        assert!(max_items(&vec![1, 2, 3], 2).is_err());
        assert!(min_items(&vec![1, 2], 2).is_ok());
        assert!(min_items(&vec![1], 2).is_err());
    }
}
