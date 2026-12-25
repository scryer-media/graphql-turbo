// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use uuid::Uuid;

use crate::{
    InputValueResult, JsonWriter, ScalarType, Value,
    types::native::{native_scalar, parse_text, returned_short},
};

impl From<Uuid> for crate::Uuid {
    fn from(value: Uuid) -> Self {
        Self(value.into_bytes())
    }
}

impl From<crate::Uuid> for Uuid {
    fn from(value: crate::Uuid) -> Self {
        Self::from_bytes(value.0)
    }
}

native_scalar!(Uuid as crate::Uuid);

impl ScalarType for Uuid {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_text::<crate::Uuid, _, _>(value, |text| crate::Uuid::parse(text).map(Into::into))
    }

    fn to_value(&self) -> Value {
        ScalarType::to_value(&crate::Uuid::from(*self))
    }

    fn write_json(&self, out: &mut JsonWriter) {
        ScalarType::write_json(&crate::Uuid::from(*self), out);
    }

    returned_short!(Uuid, crate::Uuid::from);
}
