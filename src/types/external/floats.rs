// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Node;

use crate::{
    InputType, InputValueError, InputValueResult, JsonWriter, Number, Result, Scalar, ScalarType,
    Value,
    registry::KnownScalar,
    resolver_utils::{Returned, Shown, View, not_finite},
};

fn read<T: InputType>(value: &Value) -> Result<f64, InputValueError<T>> {
    match value {
        Value::Number(number) => number
            .as_f64()
            .ok_or_else(|| InputValueError::custom("Invalid number")),
        _ => Err(InputValueError::expected_type(value.clone())),
    }
}

/// The nearest `f32`. One that is too large for the type would be infinite.
fn read_single(value: &Value) -> InputValueResult<f32> {
    let single = read(value)? as f32;
    if single.is_finite() {
        Ok(single)
    } else {
        Err(InputValueError::custom("The number is too large"))
    }
}

/// The `Float` scalar type represents signed double-precision fractional values as specified by [IEEE 754](https://en.wikipedia.org/wiki/IEEE_floating_point).
#[Scalar(internal, name = "Float")]
impl ScalarType for f32 {
    const LOOKS: bool = true;

    const KNOWN: Option<KnownScalar> = Some(KnownScalar::Single);

    const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        read_single(value)
    }

    #[inline]
    fn parse_node(value: Node<'_>) -> Option<Self> {
        let single = value.float()? as Self;
        single.is_finite().then_some(single)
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
    const LOOKS: bool = true;

    const KNOWN: Option<KnownScalar> = Some(KnownScalar::Float);

    const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        read(value).map(|number| number as Self)
    }

    #[inline]
    fn parse_node(value: Node<'_>) -> Option<Self> {
        value.float()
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
