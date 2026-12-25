// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::net::IpAddr;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// Implement the IP scalar
///
/// The input/output is in the respective IP format
#[Scalar(
    internal,
    name = "IpAddr",
    specified_by_url = "https://en.wikipedia.org/wiki/IP_address"
)]
impl ScalarType for IpAddr {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(s.parse()?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}
