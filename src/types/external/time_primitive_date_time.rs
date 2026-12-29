// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::PrimitiveDateTime;

use crate::types::{LocalDateTime, LocalDateTimeError, native::converted_scalar};

converted_scalar!(PrimitiveDateTime as LocalDateTime);

impl TryFrom<PrimitiveDateTime> for LocalDateTime {
    type Error = LocalDateTimeError;

    fn try_from(value: PrimitiveDateTime) -> Result<Self, Self::Error> {
        Self::of(value.date(), value.time())
    }
}

impl TryFrom<LocalDateTime> for PrimitiveDateTime {
    type Error = LocalDateTimeError;

    fn try_from(value: LocalDateTime) -> Result<Self, Self::Error> {
        Ok(Self::new(value.date.try_into()?, value.time.try_into()?))
    }
}

#[cfg(test)]
mod tests {
    use time::{PrimitiveDateTime, macros::datetime};

    use crate::{ScalarType, Value};

    #[test]
    fn test_primitive_date_time_to_value() {
        let cases = [
            (
                datetime!(2022-01-12 07:30:19.12345),
                "2022-01-12T07:30:19.123450",
            ),
            (datetime!(2022-01-12 07:30:19), "2022-01-12T07:30:19"),
        ];
        for (value, expected) in cases {
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!(
                    "Unexpected Value type when formatting PrimitiveDateTime: {:?}",
                    value
                );
            }
        }
    }

    #[test]
    fn test_primitive_date_time_parse() {
        let cases = [
            (
                "2022-01-12T07:30:19.12345",
                datetime!(2022-01-12 07:30:19.12345),
            ),
            ("2022-01-12T07:30:19.0", datetime!(2022-01-12 07:30:19)),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <PrimitiveDateTime as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
