// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much an input value counts.

use graphql_turbo_value::Value as InputValue;

use crate::Value;

/// Longer text counts more.
const TEXT_PER_VALUE: usize = 64;

#[inline]
pub(crate) const fn text_weight(text: &str) -> usize {
    weight_of_text(text.len())
}

/// The weight of a text with so many bytes.
#[inline]
pub(crate) const fn weight_of_text(bytes: usize) -> usize {
    1 + bytes / TEXT_PER_VALUE
}

#[inline]
pub(crate) fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => text_weight(text),
        Value::List(_) | Value::Object(_) => weight_of_items(value),
        _ => 1,
    }
}

#[cfg(test)]
thread_local! {
    /// How many values of lists were weighed.
    pub(super) static WEIGHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn weight_of_items(value: &Value) -> usize {
    #[cfg(test)]
    if let Value::List(items) = value {
        WEIGHED.with(|weighed| weighed.set(weighed.get() + items.len()));
    }
    match value {
        Value::List(items) => 1 + items.iter().map(weight).sum::<usize>(),
        // The name of a field takes about as much as a value.
        Value::Object(fields) => 1 + fields.len() + fields.values().map(weight).sum::<usize>(),
        _ => 1,
    }
}

#[inline]
pub(crate) fn literal_weight(value: &InputValue) -> usize {
    match value {
        InputValue::String(text) => text_weight(text),
        InputValue::List(_) | InputValue::Object(_) => literal_weight_of_items(value),
        _ => 1,
    }
}

pub(super) fn literal_weight_of_items(value: &InputValue) -> usize {
    match value {
        InputValue::List(items) => 1 + items.iter().map(literal_weight).sum::<usize>(),
        InputValue::Object(fields) => {
            1 + fields.len() + fields.values().map(literal_weight).sum::<usize>()
        }
        _ => 1,
    }
}
