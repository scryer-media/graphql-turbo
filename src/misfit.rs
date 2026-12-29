// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the validation of a query, and those who read a value for a field, decide alike.

use crate::{IntWidth, Number, Value, error::Shown};

/// Why a value is not one of its type, although it is of the right kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Misfit<'a> {
    /// The enum does not have this name.
    EnumValue {
        type_name: &'a str,
        name: &'a str,
    },
    /// A number that is no integer, or has more than 64 bits.
    Fraction,
    Zero,
    NotWithin {
        min: i128,
        max: i128,
    },
    /// An input object of which exactly one field is given has none, or more.
    NotOneField,
    /// The input object does not have a field with this name.
    UnknownField {
        type_name: &'a str,
        name: &'a str,
    },
}

impl Misfit<'_> {
    /// What it says, and where in there the value is.
    #[cold]
    pub(crate) fn text(&self) -> (String, Shown) {
        let text = match self {
            Self::EnumValue { type_name, name } => {
                let before =
                    format!("enumeration type \"{type_name}\" does not contain the value \"");
                let start = before.len();
                let text = format!("{before}{}\"", crate::echo(name));
                let end = text.len().saturating_sub(1);
                return (text, Some(start..end));
            }
            Self::Fraction => "Only integers of up to 64 bits are accepted.".to_owned(),
            Self::Zero => "Only non zero are accepted.".to_owned(),
            Self::NotWithin { min, max } => {
                format!("Only integers from {min} to {max} are accepted.")
            }
            Self::NotOneField => "Oneof input objects require exactly one field".to_owned(),
            Self::UnknownField { type_name, name } => {
                let name = crate::echo(name);
                format!("unknown field \"{name}\" of type \"{type_name}\"")
            }
        };
        (text, None)
    }
}

/// The number, if it is an integer within the bounds.
#[inline]
pub(crate) fn integer(number: &Number, (min, max): (i128, i128)) -> Result<i128, Misfit<'static>> {
    let signed = number.as_i64().map(i128::from);
    match signed.or_else(|| number.as_u64().map(i128::from)) {
        None => Err(Misfit::Fraction),
        Some(number) if number < min || number > max => Err(Misfit::NotWithin { min, max }),
        Some(number) => Ok(number),
    }
}

impl IntWidth {
    /// Why an `Int` cannot be the number.
    pub(crate) fn misfit(self, number: &Number) -> Option<Misfit<'static>> {
        let bounds = match self {
            Self::Bits32 => (i32::MIN.into(), i32::MAX.into()),
            Self::Bits64 => (i64::MIN.into(), u64::MAX.into()),
        };
        integer(number, bounds).err()
    }
}

/// The name that stands for a value of an enum. JSON has no other text for it than a string,
/// while a query has: a string that `is_written` there is none.
#[inline]
pub(crate) fn enum_name(value: &Value, is_written: impl FnOnce() -> bool) -> Option<&str> {
    match value {
        Value::Enum(name) => Some(name.as_str()),
        Value::String(name) if !is_written() => Some(name.as_str()),
        _ => None,
    }
}
