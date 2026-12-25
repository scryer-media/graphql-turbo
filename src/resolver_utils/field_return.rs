// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Turns what an interface implementer's field method returns into a `Result`.
//!
//! A method in an `#[Object]` impl keeps the return type it was written with,
//! a plain value or a `Result`. An interface calls the same method on each of
//! its implementers, so it accepts either: `(&value).field_return_kind()`
//! resolves to [`FieldReturnResult`] for a `Result` and, through one more
//! autoref, to [`FieldReturnValue`] for anything else.

use crate::Error;

/// Picks the conversion for a `Result`.
#[doc(hidden)]
pub trait FieldReturnResult {
    fn field_return_kind(&self) -> ResultReturn {
        ResultReturn
    }
}

impl<T, E> FieldReturnResult for Result<T, E> {}

/// Picks the conversion for a plain value.
#[doc(hidden)]
pub trait FieldReturnValue {
    fn field_return_kind(&self) -> ValueReturn {
        ValueReturn
    }
}

impl<T> FieldReturnValue for &T {}

/// Converts a field method's `Result`.
#[doc(hidden)]
pub struct ResultReturn;

impl ResultReturn {
    pub fn convert<T, E: Into<Error>>(self, value: Result<T, E>) -> Result<T, Error> {
        value.map_err(Into::into)
    }
}

/// Converts a field method's plain value.
#[doc(hidden)]
pub struct ValueReturn;

impl ValueReturn {
    pub fn convert<T>(self, value: T) -> Result<T, Error> {
        Ok(value)
    }
}

/// Both traits, without names. One of the two is of no use to a type, which the compiler
/// says about an import of each of them and not about one of all that is in here.
#[doc(hidden)]
pub mod returns {
    pub use super::{FieldReturnResult as _, FieldReturnValue as _};
}

/// What a field method returned, as a `Result` with the error of the library. It is in
/// one place, and not in what is made for each field.
#[doc(hidden)]
#[macro_export]
macro_rules! __returned {
    ($value:expr) => {{
        use $crate::resolver_utils::returns::*;
        let value = $value;
        (&value).field_return_kind().convert(value)
    }};
}
