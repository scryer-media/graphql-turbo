use url::Url;

use crate::{InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value};

#[Scalar(internal, specified_by_url = "https://url.spec.whatwg.org/")]
/// URL is a String implementing the [URL Standard](https://url.spec.whatwg.org/)
impl ScalarType for Url {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(Url::parse(&s)?),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self.as_str());
    }
}
