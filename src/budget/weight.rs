// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much an input value counts.

use graphql_turbo_value::{BYTES_PER_VALUE, Node, Value as InputValue};

use crate::Value;

// `BYTES_PER_VALUE` is how much memory a value stands for. A longer text counts more, and so
// does what is read into a Rust type that takes more.

/// The most bytes of a Rust type that counts for nothing beyond the value that it is read
/// from: it takes no more than that value does itself, which some features make larger.
pub(crate) const SMALL_ROOM: usize = if size_of::<Value>() > BYTES_PER_VALUE {
    size_of::<Value>()
} else {
    BYTES_PER_VALUE
};

/// How much `count` values of a Rust type of this size count beyond the one that each of
/// them does as the value that it is read from.
#[inline]
pub(crate) const fn room_weight(size: usize, count: usize) -> usize {
    if size <= SMALL_ROOM {
        return 0;
    }
    ((size - 1) / BYTES_PER_VALUE).saturating_mul(count)
}

#[inline]
pub(crate) const fn text_weight(text: &str) -> usize {
    weight_of_text(text.len())
}

/// The weight of a text with so many bytes.
#[inline]
pub(crate) const fn weight_of_text(bytes: usize) -> usize {
    1 + bytes / BYTES_PER_VALUE
}

// Always, here and below: otherwise it is up to the compiler which of the two that call each
// other is part of the other, and most values have nothing in them.
#[inline(always)]
pub(crate) fn weight(value: &Value) -> usize {
    match value {
        Value::String(text) => text_weight(text),
        Value::Enum(name) => text_weight(name),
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
                if let Value::String(_) | Value::Enum(_) | Value::List(_) | Value::Object(_) = item
                {
                    all += weight(item) - 1;
                }
            }
        }
        // The name of a field takes about as much as a value, and more if it is longer.
        Value::Object(fields) => {
            for (name, value) in fields {
                all += text_weight(name) + weight(value);
            }
        }
        _ => {}
    }
    all
}

/// The same for the value of a variable, where it is. For one of a request this was added up
/// when it was read.
#[inline]
pub(super) fn node_weight(node: Node<'_>) -> usize {
    node.weight()
        .or_else(|| node.as_value().map(weight))
        .unwrap_or(1)
}

#[inline(always)]
pub(crate) fn literal_weight(value: &InputValue) -> usize {
    match value {
        InputValue::String(text) => text_weight(text),
        InputValue::Enum(name) => text_weight(name),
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
            for (name, value) in fields {
                all += text_weight(name) + literal_weight(value);
            }
        }
        _ => {}
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Name, value};

    #[test]
    fn long_names_count_as_long_texts_do() {
        let long = "n".repeat(640);
        let name = Name::new(&long);
        assert_eq!(weight(&Value::Enum(name.clone())), 11);
        assert_eq!(literal_weight(&InputValue::Enum(name.clone())), 11);
        // The list, and each of its items.
        let list = vec![Value::Enum(name.clone()); 3];
        assert_eq!(weight(&Value::List(list)), 1 + 3 * 11);
        // The object, the name and the value.
        let object = Value::Object([(name, Value::from(1))].into_iter().collect());
        assert_eq!(weight(&object), 1 + 11 + 1);
        assert_eq!(literal_weight(&object.into_value().unwrap()), 1 + 11 + 1);
        assert_eq!(weight(&value!({ "a": 1, "b": 2 })), 5);
    }
}
