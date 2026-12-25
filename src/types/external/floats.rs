use crate::{
    InputValueError, InputValueResult, JsonWriter, Number, Result, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View, not_finite},
};

/// The `Float` scalar type represents signed double-precision fractional values as specified by [IEEE 754](https://en.wikipedia.org/wiki/IEEE_floating_point).
#[Scalar(internal, name = "Float")]
impl ScalarType for f32 {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::Number(n) => Ok(n
                .as_f64()
                .ok_or_else(|| InputValueError::from("Invalid number"))?
                as Self),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn is_valid(value: &Value) -> bool {
        matches!(value, Value::Number(_))
    }

    fn to_value(&self) -> Value {
        match Number::from_f64(*self as f64) {
            Some(n) => Value::Number(n),
            None => Value::Null,
        }
    }

    fn try_to_value(&self, name: Option<&str>) -> Result<Value> {
        match Number::from_f64(*self as f64) {
            Some(n) => Ok(Value::Number(n)),
            None => Err(not_finite(name.unwrap_or("Float"), *self as f64)),
        }
    }

    fn write_json(&self, out: &mut JsonWriter) {
        if !self.try_write_json(out) {
            out.null();
        }
    }

    fn try_write_json(&self, out: &mut JsonWriter) -> bool {
        out.float(*self as f64).is_ok()
    }

    fn scalar_view(&self) -> View<'_> {
        View::float(*self as f64)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(View::float(self as f64))
    }
}

/// The `Float` scalar type represents signed double-precision fractional values as specified by [IEEE 754](https://en.wikipedia.org/wiki/IEEE_floating_point).
#[Scalar(internal, name = "Float")]
impl ScalarType for f64 {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::Number(n) => Ok(n
                .as_f64()
                .ok_or_else(|| InputValueError::from("Invalid number"))?
                as Self),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn is_valid(value: &Value) -> bool {
        matches!(value, Value::Number(_))
    }

    fn to_value(&self) -> Value {
        match Number::from_f64(*self) {
            Some(n) => Value::Number(n),
            None => Value::Null,
        }
    }

    fn try_to_value(&self, name: Option<&str>) -> Result<Value> {
        match Number::from_f64(*self) {
            Some(n) => Ok(Value::Number(n)),
            None => Err(not_finite(name.unwrap_or("Float"), *self)),
        }
    }

    fn write_json(&self, out: &mut JsonWriter) {
        if !self.try_write_json(out) {
            out.null();
        }
    }

    fn try_write_json(&self, out: &mut JsonWriter) -> bool {
        out.float(*self).is_ok()
    }

    fn scalar_view(&self) -> View<'_> {
        View::float(*self)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(View::float(self))
    }
}
