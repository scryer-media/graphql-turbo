// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::{OffsetDateTime, Timestamp, UtcDateTime, UtcOffset};

use crate::{DateTimeError, types::native::converted_scalar};

converted_scalar!(OffsetDateTime as DateTime, |value| {
    // The scalar has no text for the seconds of an offset. Without them it is the same
    // instant.
    let offset = value.offset().whole_seconds() / 60 * 60;
    crate::DateTime::new(value.unix_timestamp(), value.nanosecond(), offset)
});

converted_scalar!(UtcDateTime as DateTime);
converted_scalar!(Timestamp as DateTime);

impl TryFrom<OffsetDateTime> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: OffsetDateTime) -> Result<Self, Self::Error> {
        let offset = value.offset().whole_seconds();
        Self::new(value.unix_timestamp(), value.nanosecond(), offset)
    }
}

impl TryFrom<crate::DateTime> for OffsetDateTime {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        let offset = UtcOffset::from_whole_seconds(value.offset_seconds())
            .map_err(|_| DateTimeError::Offset)?;
        // In UTC it may be in a year that the type does not have.
        Self::from_unix_timestamp(value.unix_seconds() + i64::from(value.offset_seconds()))
            .and_then(|local| local.replace_nanosecond(value.subsec_nanos()))
            .map(|local| local.replace_offset(offset))
            .map_err(|_| DateTimeError::OutOfRange)
    }
}

impl TryFrom<UtcDateTime> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: UtcDateTime) -> Result<Self, Self::Error> {
        Self::from_unix(value.unix_timestamp(), value.nanosecond())
    }
}

impl TryFrom<crate::DateTime> for UtcDateTime {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        Self::from_unix_timestamp(value.unix_seconds())
            .and_then(|utc| utc.replace_nanosecond(value.subsec_nanos()))
            .map_err(|_| DateTimeError::OutOfRange)
    }
}

impl TryFrom<Timestamp> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: Timestamp) -> Result<Self, Self::Error> {
        Self::from_unix(value.as_seconds(), value.nanosecond())
    }
}

impl TryFrom<crate::DateTime> for Timestamp {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        Self::new(value.unix_seconds(), value.subsec_nanos()).map_err(|_| DateTimeError::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use time::{OffsetDateTime, macros::datetime};

    use crate::{ScalarType, Value};

    #[test]
    fn test_offset_date_time_to_value() {
        let cases = [
            (
                datetime!(2022-01-12 07:30:19.12345 +3:30),
                "2022-01-12T07:30:19.123450+03:30",
            ),
            (datetime!(2022-01-12 07:30:19-0), "2022-01-12T07:30:19Z"),
        ];
        for (value, expected) in cases {
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!(
                    "Unexpected Value type when formatting OffsetDateTime: {:?}",
                    value
                );
            }
        }
    }

    #[test]
    fn test_offset_date_time_parse() {
        let cases = [
            (
                "2022-01-12T04:00:19.12345Z",
                datetime!(2022-01-12 07:30:19.12345 +3:30),
            ),
            (
                "2022-01-12T23:22:19.12345-00:00",
                datetime!(2022-01-12 23:22:19.12345-0),
            ),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <OffsetDateTime as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
