// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use url::Url;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

#[Scalar(internal, specified_by_url = "https://url.spec.whatwg.org/")]
/// URL is a String implementing the [URL Standard](https://url.spec.whatwg.org/)
impl ScalarType for Url {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(Url::parse(s)?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self.as_str());
    }
}
