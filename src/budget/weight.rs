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

// Always, here and below: otherwise it is up to the compiler which of the two that call each
// other is part of the other, and most values have nothing in them.
#[inline(always)]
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

// Loops, as the adapters of an iterator are functions of their own if the compiler sees no
// more than this file.
pub(super) fn weight_of_items(value: &Value) -> usize {
    #[cfg(test)]
    if let Value::List(items) = value {
        WEIGHED.with(|weighed| weighed.set(weighed.get() + items.len()));
    }
    let mut all = 1;
    match value {
        // Each counts for one at least, which is all for most of them.
        Value::List(items) => {
            all += items.len();
            for item in items {
                if let Value::String(_) | Value::List(_) | Value::Object(_) = item {
                    all += weight(item) - 1;
                }
            }
        }
        // The name of a field takes about as much as a value.
        Value::Object(fields) => {
            all += fields.len();
            for value in fields.values() {
                all += weight(value);
            }
        }
        _ => {}
    }
    all
}

#[inline(always)]
pub(crate) fn literal_weight(value: &InputValue) -> usize {
    match value {
        InputValue::String(text) => text_weight(text),
        InputValue::List(_) | InputValue::Object(_) => literal_weight_of_items(value),
        _ => 1,
    }
}

pub(super) fn literal_weight_of_items(value: &InputValue) -> usize {
    let mut all = 1;
    match value {
        InputValue::List(items) => {
            for item in items {
                all += literal_weight(item);
            }
        }
        InputValue::Object(fields) => {
            all += fields.len();
            for value in fields.values() {
                all += literal_weight(value);
            }
        }
        _ => {}
    }
    all
}
