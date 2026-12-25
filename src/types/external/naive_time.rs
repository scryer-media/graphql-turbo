use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use super::date_text::DateText;
use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

#[Scalar(internal)]
/// ISO 8601 calendar date without timezone.
/// Format: %Y-%m-%d
///
/// # Examples
///
/// * `1994-11-13`
/// * `2000-02-24`
impl ScalarType for NaiveDate {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(NaiveDate::parse_from_str(&s, "%Y-%m-%d")?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.format("%Y-%m-%d").to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = DateText::new();
        text.date(*self);
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.display(self.format("%Y-%m-%d")),
        }
    }
}

#[Scalar(internal)]
/// ISO 8601 time without timezone.
/// Allows for the nanosecond precision and optional leap second representation.
/// Format: %H:%M:%S%.f
///
/// # Examples
///
/// * `08:59:60.123`
impl ScalarType for NaiveTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(NaiveTime::parse_from_str(&s, "%H:%M:%S%.f")?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.format("%H:%M:%S%.f").to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = DateText::new();
        text.time(*self);
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.display(self.format("%H:%M:%S%.f")),
        }
    }
}

#[Scalar(internal)]
/// ISO 8601 combined date and time without timezone.
///
/// # Examples
///
/// * `2015-07-01T08:59:60.123`,
impl ScalarType for NaiveDateTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(NaiveDateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S%.f")?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.format("%Y-%m-%dT%H:%M:%S%.f").to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = DateText::new();
        text.date(self.date());
        text.separator(b'T');
        text.time(self.time());
        match text.as_str() {
            Some(text) => out.raw(text),
            None => out.display(self.format("%Y-%m-%dT%H:%M:%S%.f")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_are_written_as_they_are_read() {
        fn check<T: ScalarType>(text: &str) {
            let Ok(value) = T::parse(Value::from(text)) else {
                panic!("cannot read {text}");
            };
            assert_eq!(value.to_value(), Value::from(text));
            let mut out = JsonWriter::default();
            value.write_json(&mut out);
            assert_eq!(out.finish(), Value::from(text));
        }

        for text in [
            "0000-01-01",
            "2024-02-29",
            "9999-12-31",
            "+10000-01-01",
            "-0044-03-15",
        ] {
            check::<NaiveDate>(text);
            check::<NaiveDateTime>(&format!("{text}T12:34:56.789"));
        }
        for text in [
            "00:00:00",
            "23:59:59",
            "01:02:03.004",
            "01:02:03.000005",
            "01:02:03.000000006",
            "23:59:60",
            "23:59:60.500",
        ] {
            check::<NaiveTime>(text);
        }
    }
}
