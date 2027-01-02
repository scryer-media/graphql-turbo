// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Node;

use crate::{
    InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value,
    registry::KnownScalar,
    resolver_utils::{Returned, Shown, View},
};

/// The `Boolean` scalar type represents `true` or `false`.
#[Scalar(internal, name = "Boolean")]
impl ScalarType for bool {
    const LOOKS: bool = true;

    const KNOWN: Option<KnownScalar> = Some(KnownScalar::Boolean);

    const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::Boolean(n) => Ok(*n),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    #[inline]
    fn parse_node(value: Node<'_>) -> Option<Self> {
        value.boolean()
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
