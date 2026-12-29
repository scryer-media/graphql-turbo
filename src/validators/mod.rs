// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The checks behind `#[graphql(validator(...))]`.

use std::{borrow::Cow, fmt::Display};

use crate::{ErrorCode, InputType, InputValueError, Value, error::InputErrorParts};

#[allow(missing_docs)]
pub(crate) mod borrowed;
mod digits;
mod length;
#[allow(missing_docs)]
pub(crate) mod limits;
mod number;
#[cfg(feature = "regex")]
#[cfg_attr(docsrs, doc(cfg(feature = "regex")))]
mod regex;

pub use digits::Digits;
pub use length::{
    chars_max_length, chars_min_length, max_items, max_length, min_items, min_length,
};
pub use number::{Num, Number, maximum, minimum, multiple_of};

#[cfg(feature = "regex")]
pub(crate) use self::regex::check_pattern;
#[cfg(feature = "regex")]
#[cfg_attr(docsrs, doc(cfg(feature = "regex")))]
pub use self::regex::{Pattern, PatternError, PatternErrorKind, regex};

/// Text that the validators of strings can check: an input type that is text, or a
/// `SecretString`.
///
/// `Kind` tells these two apart, for the compiler: it finds out which it is.
#[diagnostic::on_unimplemented(
    message = "the validators of lengths and `regex` check strings, and `{Self}` is not one",
    label = "not a string",
    note = "implement `AsRef<str>` for it, or use `validator(custom = ...)`"
)]
pub trait Text<Kind = Plain>: InputType {
    /// The text.
    fn text(&self) -> &str;
}

/// The kind of [`Text`] that is an `AsRef<str>`.
#[doc(hidden)]
pub enum Plain {}

/// The kind of [`Text`] that a `SecretString` is.
#[doc(hidden)]
#[cfg(feature = "secrecy")]
pub enum Secret {}

impl<T: AsRef<str> + InputType> Text for T {
    fn text(&self) -> &str {
        self.as_ref()
    }
}

#[cfg(feature = "secrecy")]
impl Text<Secret> for secrecy::SecretString {
    fn text(&self) -> &str {
        secrecy::ExposeSecret::expose_secret(self)
    }
}

type TypeName = fn() -> Cow<'static, str>;

/// What the error of a validator says.
enum Message<'a> {
    /// Something about the value that is in the middle.
    Value(&'a dyn Display, &'a dyn Display, &'a dyn Display),
    /// Nothing that tells the value.
    #[cfg(feature = "regex")]
    Without(&'a dyn Display),
}

/// The error of a validator. Compiled once, and not for each type.
#[cold]
fn refuse(
    type_name: TypeName,
    code: ErrorCode,
    message: Message<'_>,
    facts: impl IntoIterator<Item = (&'static str, Value)>,
) -> Box<InputErrorParts> {
    let mut parts = match message {
        Message::Value(before, value, after) => {
            InputErrorParts::about(&type_name, before, value, after)
        }
        #[cfg(feature = "regex")]
        Message::Without(message) => InputErrorParts::custom(&type_name, message),
    };
    parts.set_code(code);
    for (name, value) in facts {
        parts.set_extension(name, value);
    }
    parts
}

/// Represents a custom input value validator.
///
/// One for a `SecretString` gets it as it is, and not the text: its `Debug` does
/// not show it, and what is made of `expose_secret()` is for the validator to keep
/// out of the error. One for a `SecretBox<T>` gets the `T`.
pub trait CustomValidator<T: InputType> {
    /// Check the value is valid.
    fn check(&self, value: &T) -> Result<(), InputValueError<T>>;
}

impl<T, F, E> CustomValidator<T> for F
where
    T: InputType,
    E: Into<InputValueError<T>>,
    F: Fn(&T) -> Result<(), E>,
{
    #[inline]
    fn check(&self, value: &T) -> Result<(), InputValueError<T>> {
        (self)(value).map_err(Into::into)
    }
}
