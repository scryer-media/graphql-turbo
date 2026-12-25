// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The limits of the fields of an input object, as data in its table. So the compiler
//! looks at the code here once for each type that has some, and not for each field.

use std::{fmt, ops::Deref};

use super::{
    Num, Number, Text, TypeName,
    length::{Unit, Wrong, wrong_length},
    number::{Side, check_multiple, check_side},
};
use crate::{InputType, error::InputErrorParts};

/// What a value has to be within.
#[derive(Clone, Copy)]
pub enum Limit {
    /// The bytes, characters or items that there may be.
    MaxLength(usize),
    MinLength(usize),
    CharsMaxLength(usize),
    CharsMinLength(usize),
    MaxItems(usize),
    MinItems(usize),
    MultipleOf(Bound),
    Maximum(Bound),
    Minimum(Bound),
}

/// The number of a limit.
#[derive(Clone, Copy)]
pub enum Bound {
    Int(i128),
    Float(f64),
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(value) => value.fmt(f),
            Self::Float(value) => value.fmt(f),
        }
    }
}

impl Number for Bound {
    fn number(&self) -> Num<'_> {
        match *self {
            Self::Int(value) => Num::Int(value),
            Self::Float(value) => Num::Float(value),
        }
    }
}

type Error = Box<InputErrorParts>;

/// The first limit that `T` is not within. The field is not checked if it is `null`.
pub(crate) type Within<T> = fn(&T, &[Limit]) -> Option<Error>;

pub(crate) fn text<T: InputType, Kind>(value: &T, limits: &[Limit]) -> Option<Error>
where
    T::RawValueType: Text<Kind>,
{
    text_within(
        value.as_raw_value()?.text(),
        limits,
        T::RawValueType::type_name,
    )
}

pub(crate) fn number<T: InputType>(value: &T, limits: &[Limit]) -> Option<Error>
where
    T::RawValueType: Number + InputType,
{
    number_within(value.as_raw_value()?, limits, T::RawValueType::type_name)
}

pub(crate) fn items<T: InputType, E>(value: &T, limits: &[Limit]) -> Option<Error>
where
    T::RawValueType: Deref<Target = [E]> + InputType,
{
    let items = value.as_raw_value()?.deref().len();
    items_within(items, limits, T::RawValueType::type_name)
}

fn text_within(text: &str, limits: &[Limit], type_name: TypeName) -> Option<Error> {
    limits.iter().find_map(|limit| {
        let chars = || text.chars().count();
        match *limit {
            Limit::MaxLength(limit) => at_most(Unit::Bytes, text.len(), limit, type_name),
            Limit::MinLength(limit) => at_least(Unit::Bytes, text.len(), limit, type_name),
            // There are no more characters than bytes.
            Limit::CharsMaxLength(limit) if text.len() <= limit => None,
            Limit::CharsMaxLength(limit) => at_most(Unit::Chars, chars(), limit, type_name),
            Limit::CharsMinLength(limit) => at_least(Unit::Chars, chars(), limit, type_name),
            _ => None,
        }
    })
}

fn items_within(items: usize, limits: &[Limit], type_name: TypeName) -> Option<Error> {
    limits.iter().find_map(|limit| match *limit {
        Limit::MaxItems(limit) => at_most(Unit::Items, items, limit, type_name),
        Limit::MinItems(limit) => at_least(Unit::Items, items, limit, type_name),
        _ => None,
    })
}

fn number_within(value: &dyn Number, limits: &[Limit], type_name: TypeName) -> Option<Error> {
    limits.iter().find_map(|limit| {
        let checked = match limit {
            Limit::MultipleOf(of) => check_multiple(value, of, type_name),
            Limit::Maximum(limit) => check_side(value, Side::AtMost, limit, type_name),
            Limit::Minimum(limit) => check_side(value, Side::AtLeast, limit, type_name),
            _ => Ok(()),
        };
        checked.err()
    })
}

fn at_most(unit: Unit, actual: usize, limit: usize, type_name: TypeName) -> Option<Error> {
    (actual > limit).then(|| wrong_length(unit, Wrong::Above, actual, limit, type_name))
}

fn at_least(unit: Unit, actual: usize, limit: usize, type_name: TypeName) -> Option<Error> {
    (actual < limit).then(|| wrong_length(unit, Wrong::Below, actual, limit, type_name))
}
