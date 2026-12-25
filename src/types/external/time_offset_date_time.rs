use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use super::text_view;
use crate::{
    DateTimeError, Error, InputValueResult, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{date_time::parse_date_time, native::native_scalar},
};

/// The RFC3339 text, for years that it has four digits for.
fn format(time: OffsetDateTime) -> Result<String, Error> {
    time.checked_to_offset(UtcOffset::UTC)
        .ok_or("The time is out of range.")?
        .format(&Rfc3339)
        .map_err(Error::from)
}

native_scalar!(OffsetDateTime as crate::DateTime);

/// Always written with an offset of zero, as `2022-01-12T04:00:19.12345Z`.
impl ScalarType for OffsetDateTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        parse_date_time(value)
    }

    fn to_value(&self) -> Value {
        format(*self).map_or(Value::Null, Value::String)
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(Value::String(format(*self)?))
    }

    fn scalar_view(&self) -> View<'_> {
        text_view(format(*self))
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(text_view(format(self)))
    }
}

impl TryFrom<OffsetDateTime> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: OffsetDateTime) -> Result<Self, Self::Error> {
        Self::from_unix(value.unix_timestamp(), value.nanosecond())?
            .with_offset(value.offset().whole_seconds())
    }
}

impl TryFrom<crate::DateTime> for OffsetDateTime {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        let offset = UtcOffset::from_whole_seconds(value.offset_seconds())
            .map_err(|_| DateTimeError::Offset)?;
        Self::from_unix_timestamp(value.unix_seconds())
            .and_then(|time| time.replace_nanosecond(value.subsec_nanos()))
            .ok()
            .and_then(|time| time.checked_to_offset(offset))
            .ok_or(DateTimeError::OutOfRange)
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
