// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::{
    Date, DateError, InputValueError, InputValueResult, JsonWriter, LocalTime, LocalTimeError,
    Scalar, ScalarType, Value,
    types::{
        ShortText,
        native::{checked_short, native_scalar, parse_as, returned_short},
    },
};

impl TryFrom<NaiveDate> for Date {
    type Error = DateError;

    fn try_from(value: NaiveDate) -> Result<Self, Self::Error> {
        let year = u32::try_from(value.year()).map_err(|_| DateError::OutOfRange)?;
        Self::new(year, value.month(), value.day())
    }
}

impl TryFrom<Date> for NaiveDate {
    type Error = DateError;

    fn try_from(value: Date) -> Result<Self, Self::Error> {
        i32::try_from(value.year())
            .ok()
            .and_then(|year| Self::from_ymd_opt(year, value.month(), value.day()))
            .ok_or(DateError::OutOfRange)
    }
}

/// If it is no leap second.
impl TryFrom<NaiveTime> for LocalTime {
    type Error = LocalTimeError;

    fn try_from(value: NaiveTime) -> Result<Self, Self::Error> {
        // It counts on for one.
        if value.nanosecond() >= 1_000_000_000 {
            return Err(LocalTimeError::LeapSecond);
        }
        Self::new(
            value.hour(),
            value.minute(),
            value.second(),
            value.nanosecond(),
        )
    }
}

impl TryFrom<LocalTime> for NaiveTime {
    type Error = LocalTimeError;

    fn try_from(value: LocalTime) -> Result<Self, Self::Error> {
        let (hour, minute, second) = (value.hour(), value.minute(), value.second());
        Self::from_hms_nano_opt(hour, minute, second, value.subsec_nanos())
            .ok_or(LocalTimeError::Nanoseconds)
    }
}

native_scalar!(NaiveDate as Date);

impl ScalarType for NaiveDate {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<Date, _>(value)
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = ShortText::new();
        text.date(*self);
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.null(),
        }
    }

    checked_short!(
        NaiveDate(NaiveDate),
        DateError,
        |value| Date::try_from(value).map(|_| value),
        |value| value.format("%Y-%m-%d").to_string()
    );
}

native_scalar!(NaiveTime as LocalTime);

impl ScalarType for NaiveTime {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<LocalTime, _>(value)
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = ShortText::new();
        text.time(*self);
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.null(),
        }
    }

    checked_short!(
        NaiveTime(NaiveTime),
        LocalTimeError,
        |value| LocalTime::try_from(value).map(|_| value),
        |value| value.format("%H:%M:%S%.f").to_string()
    );
}

#[Scalar(internal)]
/// ISO 8601 combined date and time without timezone.
///
/// # Examples
///
/// * `2015-07-01T08:59:60.123`,
impl ScalarType for NaiveDateTime {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.format("%Y-%m-%dT%H:%M:%S%.f").to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = ShortText::new();
        text.date(self.date());
        text.push(b'T');
        text.time(self.time());
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.display(self.format("%Y-%m-%dT%H:%M:%S%.f")),
        }
    }

    returned_short!(NaiveDateTime, |value| value);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(value: &impl ScalarType) -> Value {
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        let written = out.finish();
        assert_eq!(value.to_value(), written);
        written
    }

    fn check<T: ScalarType>(text: &str) {
        let Ok(value) = T::parse(Value::from(text)) else {
            panic!("cannot read {text}");
        };
        assert_eq!(write(&value), Value::from(text));
    }

    #[test]
    fn dates_and_times_are_written_as_they_are_read() {
        for text in ["0000-01-01", "2024-02-29", "9999-12-31"] {
            check::<NaiveDate>(text);
            check::<NaiveDateTime>(&format!("{text}T12:34:56.789"));
        }
        for text in ["+10000-01-01", "-0044-03-15"] {
            check::<NaiveDateTime>(&format!("{text}T12:34:56.789"));
        }
        for text in [
            "00:00:00",
            "23:59:59",
            "01:02:03.004",
            "01:02:03.000005",
            "01:02:03.000000006",
        ] {
            check::<NaiveTime>(text);
        }
    }

    /// Those that only `chrono` has.
    #[test]
    fn a_date_that_cannot_be_read_is_an_error() {
        fn check<T: ScalarType>(value: &T, text: &str) {
            assert!(value.try_to_value(None).is_err());
            assert_eq!(write(value), Value::Null);
            assert!(T::parse(text.into()).is_err());
        }
        for (date, text) in [
            (NaiveDate::from_ymd_opt(10000, 1, 1), "+10000-01-01"),
            (NaiveDate::from_ymd_opt(-44, 3, 15), "-0044-03-15"),
        ] {
            check(&date.unwrap(), text);
        }
        let leap = NaiveTime::from_hms_nano_opt(23, 59, 59, 1_500_000_000).unwrap();
        check(&leap, "23:59:60.500");
        assert_eq!(LocalTime::try_from(leap), Err(LocalTimeError::LeapSecond));
    }
}
