// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(any(feature = "resolvers", feature = "chrono-local"))]
use chrono::Local;
use chrono::{FixedOffset, Offset, TimeZone, Utc};

use crate::{DateTimeError, types::native::converted_scalar};

converted_scalar!(chrono::DateTime<FixedOffset> as DateTime, written);
#[cfg(any(feature = "resolvers", feature = "chrono-local"))]
converted_scalar!(chrono::DateTime<Local> as DateTime, written);
converted_scalar!(chrono::DateTime<Utc> as DateTime, written);

impl<Tz: TimeZone> TryFrom<chrono::DateTime<Tz>> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: chrono::DateTime<Tz>) -> Result<Self, Self::Error> {
        // `chrono` has a leap second as one with too many nanoseconds.
        match value.timestamp_subsec_nanos() {
            nanos @ ..1_000_000_000 => {
                let offset = value.offset().fix().local_minus_utc();
                Self::new(value.timestamp(), nanos, offset)
            }
            _ => Err(DateTimeError::LeapSecond),
        }
    }
}

impl TryFrom<crate::DateTime> for chrono::DateTime<FixedOffset> {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        let offset = FixedOffset::east_opt(value.offset_seconds()).ok_or(DateTimeError::Offset)?;
        Ok(chrono::DateTime::<Utc>::try_from(value)?.with_timezone(&offset))
    }
}

#[cfg(any(feature = "resolvers", feature = "chrono-local"))]
impl TryFrom<crate::DateTime> for chrono::DateTime<Local> {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        Ok(chrono::DateTime::<Utc>::try_from(value)?.with_timezone(&Local))
    }
}

impl TryFrom<crate::DateTime> for chrono::DateTime<Utc> {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        Self::from_timestamp(value.unix_seconds(), value.subsec_nanos())
            .ok_or(DateTimeError::OutOfRange)
    }
}

/// The same instant with an offset that the scalar has a text for. That of most
/// places had seconds before there were time zones.
fn whole_minutes<Tz: TimeZone>(value: &chrono::DateTime<Tz>) -> chrono::DateTime<FixedOffset> {
    let value = value.fixed_offset();
    let seconds = value.offset().local_minus_utc();
    match FixedOffset::east_opt(seconds / 60 * 60) {
        Some(offset) if seconds % 60 != 0 => value.with_timezone(&offset),
        _ => value,
    }
}

/// The scalar of the value with [`whole_minutes`].
fn written<Tz: TimeZone>(value: chrono::DateTime<Tz>) -> Result<crate::DateTime, DateTimeError> {
    whole_minutes(&value).try_into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{JsonWriter, ScalarType, Value};

    #[test]
    fn dates_are_written_as_the_scalar_is() {
        for (value, expected) in [
            ("1970-01-01T00:00:00Z", "1970-01-01T00:00:00Z"),
            (
                "2024-02-29T23:59:59.5-03:30",
                "2024-02-29T23:59:59.500-03:30",
            ),
            (
                "0000-12-31T01:02:03.000004+14:00",
                "0000-12-31T01:02:03.000004+14:00",
            ),
            (
                "9999-10-20T10:20:30.000000005+00:59",
                "9999-10-20T10:20:30.000000005+00:59",
            ),
            ("1999-09-09T09:09:09.120Z", "1999-09-09T09:09:09.120Z"),
        ] {
            let value: chrono::DateTime<FixedOffset> = value.parse().unwrap();
            assert_eq!(ScalarType::to_value(&value), Value::from(expected));
            let mut out = JsonWriter::default();
            ScalarType::write_json(&value, &mut out);
            assert_eq!(out.finish(), Value::from(expected));
        }
    }

    #[test]
    fn a_date_that_the_scalar_does_not_have_is_an_error() {
        for (value, error) in [
            ("+10000-01-01T00:00:00Z", DateTimeError::OutOfRange),
            ("9999-12-31T23:59:60Z", DateTimeError::LeapSecond),
            ("-0001-12-31T23:59:59Z", DateTimeError::OutOfRange),
            ("2016-12-31T23:59:60.25Z", DateTimeError::LeapSecond),
        ] {
            let value: chrono::DateTime<FixedOffset> = value.parse().unwrap();
            assert_eq!(written(value), Err(error));
            assert!(value.try_to_value(None).is_err());
            assert_eq!(ScalarType::to_value(&value), Value::Null);
            let mut out = JsonWriter::default();
            ScalarType::write_json(&value, &mut out);
            assert_eq!(out.finish(), Value::Null);
        }
    }

    #[test]
    fn an_offset_with_seconds_is_written_without_them() {
        for (seconds, expected) in [
            (30, "2024-01-01T00:00:00Z"),
            (-29, "2024-01-01T00:00:00Z"),
            (-3570, "2023-12-31T23:01:00-00:59"),
            (86_399, "2024-01-01T23:59:00+23:59"),
        ] {
            let offset = FixedOffset::east_opt(seconds).unwrap();
            let value: chrono::DateTime<Utc> = "2024-01-01T00:00:00Z".parse().unwrap();
            let value = value.with_timezone(&offset);
            let mut out = JsonWriter::default();
            ScalarType::write_json(&value, &mut out);
            let text = out.finish();
            assert_eq!(text, ScalarType::to_value(&value));
            assert_eq!(text, Value::from(expected));
        }
    }
}
