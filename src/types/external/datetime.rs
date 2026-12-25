use chrono::{DateTime, Datelike, FixedOffset, Local, Offset, TimeZone, Utc};

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// Writes the RFC3339 text, which chrono itself only gives as a `String`.
fn write_rfc3339<Tz: TimeZone>(value: &DateTime<Tz>, out: &mut JsonWriter) {
    let offset = value.offset().fix();
    // The local time of a date at the very end of what there is may be past it.
    let usual = (0..=9999).contains(&value.naive_utc().year());
    if usual && offset.local_minus_utc() % 60 == 0 {
        out.display(format_args!("{:?}{offset}", value.naive_local()));
    } else {
        // The offset is rounded to a minute.
        out.string(&value.to_rfc3339());
    }
}

/// Implement the DateTime<FixedOffset> scalar
///
/// The input/output is a string in RFC3339 format.
#[Scalar(
    internal,
    name = "DateTime",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc3339"
)]
impl ScalarType for DateTime<FixedOffset> {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(s) => Ok(s.parse::<DateTime<FixedOffset>>()?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_rfc3339())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        write_rfc3339(self, out);
    }
}

/// Implement the DateTime<Local> scalar
///
/// The input/output is a string in RFC3339 format.
#[Scalar(
    internal,
    name = "DateTime",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc3339"
)]
impl ScalarType for DateTime<Local> {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(s) => Ok(s.parse::<DateTime<Local>>()?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_rfc3339())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        write_rfc3339(self, out);
    }
}

/// Implement the DateTime<Utc> scalar
///
/// The input/output is a string in RFC3339 format.
#[Scalar(
    internal,
    name = "DateTime",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc3339"
)]
impl ScalarType for DateTime<Utc> {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(s) => Ok(s.parse::<DateTime<Utc>>()?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_rfc3339())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        write_rfc3339(self, out);
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset, TimeDelta, TimeZone};

    use crate::{JsonWriter, ScalarType};

    fn text(value: &impl ScalarType) -> String {
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        graphql_turbo_value::json::to_string(&out.finish()).unwrap()
    }

    #[test]
    fn written_as_rfc3339() {
        let start = [-70_000_000_000, -1, 0, 1_700_000_000, 300_000_000_000];
        let nanos = [0, 1_000_000, 123_456_000, 999_999_999];
        for (secs, nanos) in start.into_iter().flat_map(|s| nanos.map(|n| (s, n))) {
            let time = DateTime::from_timestamp(secs, 0).unwrap() + TimeDelta::nanoseconds(nanos);
            assert_eq!(text(&time), format!("\"{}\"", time.to_rfc3339()));
            for offset in [0, 3_600, -12_600, 20_700, 1_234, -59] {
                let zone = FixedOffset::east_opt(offset).unwrap();
                let time = zone.from_utc_datetime(&time.naive_utc());
                assert_eq!(text(&time), format!("\"{}\"", time.to_rfc3339()));
            }
        }
    }
}
