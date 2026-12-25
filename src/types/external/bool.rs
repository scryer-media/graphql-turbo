use crate::{
    InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View},
};

/// The `Boolean` scalar type represents `true` or `false`.
#[Scalar(internal, name = "Boolean")]
impl ScalarType for bool {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::Boolean(n) => Ok(n),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::Boolean(_) => Ok(()),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::Boolean(*self)
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.bool(*self);
    }

    fn scalar_view(&self) -> View<'_> {
        View::bool(*self)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(View::bool(self))
    }
}
