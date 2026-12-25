// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// The `Char` scalar type represents a unicode char.
/// The input and output values are a string, and there can only be one unicode
/// character in this string.
#[Scalar(internal)]
impl ScalarType for char {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => {
                let mut chars = s.chars();
                match chars.next() {
                    Some(ch) if chars.next().is_none() => Ok(ch),
                    Some(_) => Err(InputValueError::custom(
                        "There can only be one unicode character in the string.",
                    )),
                    None => Err(InputValueError::custom("A unicode character is required.")),
                }
            }
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String((*self).into())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self.encode_utf8(&mut [0; 4]));
    }
}
