// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::{
    Date, DateError, LocalTime, LocalTimeError,
    types::{self, LocalDateTimeError, native::converted_scalar},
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

converted_scalar!(NaiveDate as Date);
converted_scalar!(NaiveTime as LocalTime);
converted_scalar!(NaiveDateTime as LocalDateTime);

impl TryFrom<NaiveDateTime> for types::LocalDateTime {
    type Error = LocalDateTimeError;

    fn try_from(value: NaiveDateTime) -> Result<Self, Self::Error> {
        Self::of(value.date(), value.time())
    }
}

impl TryFrom<types::LocalDateTime> for NaiveDateTime {
    type Error = LocalDateTimeError;

    fn try_from(value: types::LocalDateTime) -> Result<Self, Self::Error> {
        Ok(Self::new(value.date.try_into()?, value.time.try_into()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{JsonWriter, ScalarType, Value};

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
            let date = date.unwrap();
            check(&date, text);
            check(&date.and_time(NaiveTime::MIN), &format!("{text}T00:00:00"));
        }
        let leap = NaiveTime::from_hms_nano_opt(23, 59, 59, 1_500_000_000).unwrap();
        check(&leap, "23:59:60.500");
        let leap_second = NaiveDate::MIN.with_year(2016).unwrap().and_time(leap);
        check(&leap_second, "2016-01-01T23:59:60.500");
        assert_eq!(LocalTime::try_from(leap), Err(LocalTimeError::LeapSecond));
    }
}
