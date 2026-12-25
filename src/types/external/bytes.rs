use bytes::Bytes;

use crate::{
    InputValueResult, JsonWriter, Output, ScalarType, Value,
    resolver_utils::Returned,
    types::{
        bytes::{Kept, parse_bytes, write},
        native::native_scalar,
    },
};

impl From<crate::Bytes> for Bytes {
    fn from(value: crate::Bytes) -> Self {
        value.0.into()
    }
}

impl From<Bytes> for crate::Bytes {
    fn from(value: Bytes) -> Self {
        Self(value.into())
    }
}

native_scalar!(Bytes as crate::Bytes);

impl ScalarType for Bytes {
    fn parse(value: Value) -> InputValueResult<Self> {
        parse_bytes(value)
    }

    fn is_valid(value: &Value) -> bool {
        matches!(value, Value::String(_))
    }

    fn to_value(&self) -> Value {
        Value::String(base64_simd::STANDARD.encode_to_string(self))
    }

    fn write_json(&self, out: &mut JsonWriter) {
        write(self, out);
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Kept(self).into_returned()
    }
}
