use std::str::FromStr;

use chrono::Duration;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

/// Implement the Duration scalar
///
/// The input/output is a string in ISO8601 format.
#[Scalar(
    internal,
    name = "Duration",
    specified_by_url = "https://en.wikipedia.org/wiki/ISO_8601#Durations"
)]
impl ScalarType for Duration {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(s) => Ok(Duration::from_std(std::time::Duration::from(
                iso8601::Duration::from_str(s)?,
            ))?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_text_is_a_duration_or_an_error() {
        for text in [
            "PT0.99999S",
            "PT0.9999999999999S",
            "PT1.S",
            "PT4294967295.999S",
            "P4294967295Y4294967295M4294967295DT4294967295H4294967295M4294967295S",
            "P99999999999W",
            "P4294967295W",
            "P",
            "",
            "P\u{e9}",
        ] {
            let _ = Duration::parse(text.into());
        }
        assert_eq!(
            Duration::parse("PT1.5S".into()).unwrap(),
            Duration::milliseconds(1500)
        );
    }
}
