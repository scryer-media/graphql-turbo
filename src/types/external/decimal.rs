// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::str::FromStr;

use rust_decimal::Decimal;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

#[Scalar(internal, name = "Decimal")]
impl ScalarType for Decimal {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(Decimal::from_str(s)?),
            Value::Number(n) => {
                // As a whole number first: a float may not hold all its digits.
                if let Some(whole) = n.as_i64() {
                    return Ok(Decimal::from(whole));
                }
                if let Some(whole) = n.as_u64() {
                    return Ok(Decimal::from(whole));
                }
                match n.as_f64() {
                    Some(f) => Decimal::try_from(f).map_err(InputValueError::custom),
                    None => Err(InputValueError::expected_type(value.clone())),
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_their_digits() {
        for whole in [0, -1, i64::MIN, 9_007_199_254_740_993] {
            assert_eq!(Decimal::parse(whole.into()).unwrap(), Decimal::from(whole));
        }
        assert_eq!(
            Decimal::parse(u64::MAX.into()).unwrap(),
            Decimal::from(u64::MAX)
        );
        let half = Value::from_f64(1.5).unwrap();
        assert_eq!(Decimal::parse(half).unwrap().to_string(), "1.5");
    }
}
