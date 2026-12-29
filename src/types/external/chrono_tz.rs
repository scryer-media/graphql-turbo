// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use chrono_tz::Tz;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// The name of a time zone of the IANA, such as `Europe/Vienna`.
#[Scalar(
    internal,
    name = "TimeZone",
    specified_by_url = "http://www.iana.org/time-zones"
)]
impl ScalarType for Tz {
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
        Value::String(self.name().to_owned())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self.name());
    }
}
