use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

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
        // The same text as the format gives, which allocates.
        out.display(format_args!("{self:?}"));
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
        // The same text as the format gives, which allocates.
        out.display(format_args!("{self:?}"));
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
        // The same text as the format gives, which allocates.
        out.display(format_args!("{self:?}"));
    }
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

    use crate::{JsonWriter, ScalarType};

    fn text(value: &impl ScalarType) -> String {
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        graphql_turbo_value::json::to_string(&out.finish()).unwrap()
    }

    #[test]
    fn written_as_formatted() {
        let days = [
            (-4, 1, 1),
            (0, 12, 31),
            (987, 2, 3),
            (2024, 2, 29),
            (10_000, 1, 1),
        ]
        .map(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d).unwrap());
        let times = [
            0,
            5,
            1_000,
            120_000_000,
            123_456_000,
            999_999_999,
            1_000_000_000,
            1_500_000_000,
        ]
        .map(|nanos| NaiveTime::from_hms_nano_opt(8, 59, 59, nanos).unwrap());
        for time in times {
            assert_eq!(text(&time), format!("\"{}\"", time.format("%H:%M:%S%.f")));
            for day in days {
                assert_eq!(text(&day), format!("\"{}\"", day.format("%Y-%m-%d")));
                let both = NaiveDateTime::new(day, time);
                assert_eq!(
                    text(&both),
                    format!("\"{}\"", both.format("%Y-%m-%dT%H:%M:%S%.f"))
                );
            }
        }
    }
}
