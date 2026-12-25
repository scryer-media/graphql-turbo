// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use super::text_view;
use crate::{
    DateTimeError, Error, InputValueResult, JsonWriter, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{
        ShortScalar, ShortText,
        native::{native_scalar, parse_as},
    },
};

/// The RFC3339 text, for years that it has four digits for.
fn format(time: OffsetDateTime) -> Result<String, Error> {
    time.checked_to_offset(UtcOffset::UTC)
        .ok_or("The time is out of range.")?
        .format(&Rfc3339)
        .map_err(Error::from)
}

/// The time itself, or why it has no text.
fn view(time: OffsetDateTime) -> View<'static> {
    match time.checked_to_offset(UtcOffset::UTC) {
        Some(utc) if (0..10_000).contains(&utc.year()) => {
            View::short(ShortScalar::OffsetDateTime(utc))
        }
        _ => text_view(format(time)),
    }
}

native_scalar!(OffsetDateTime as crate::DateTime);

/// Always written with an offset of zero, as `2022-01-12T04:00:19.12345Z`.
impl ScalarType for OffsetDateTime {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<crate::DateTime, _>(value)
    }

    fn to_value(&self) -> Value {
        format(*self).map_or(Value::Null, Value::String)
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(Value::String(format(*self)?))
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = ShortText::new();
        let utc = self.checked_to_offset(UtcOffset::UTC);
        let written = utc.and_then(|utc| {
            text.year_month_day(
                u32::try_from(utc.year()).ok()?,
                u8::from(utc.month()).into(),
                utc.day().into(),
            );
            text.push(b'T');
            text.hour_minute_second(
                utc.hour().into(),
                utc.minute().into(),
                utc.second().into(),
                0,
            );
            if utc.nanosecond() > 0 {
                text.shortest_fraction(utc.nanosecond());
            }
            text.push(b'Z');
            text.as_str()
        });
        match written {
            Some(text) => out.raw(text),
            None => out.value(&self.to_value()),
        }
    }

    fn scalar_view(&self) -> View<'_> {
        view(*self)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(view(self))
    }
}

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

#[cfg(test)]
mod tests {
    use time::{OffsetDateTime, macros::datetime};

    use crate::{ScalarType, Value};

    #[test]
    fn test_offset_date_time_to_value() {
        let cases = [
            (
                datetime!(2022-01-12 07:30:19.12345 +3:30),
                "2022-01-12T04:00:19.12345Z",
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
