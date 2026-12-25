// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use bytes::Bytes;

use crate::{
    InputValueError, InputValueResult, ScalarType, Value,
    types::{
        bytes::{encode, parse_bytes},
        native::native_scalar,
    },
};
#[cfg(feature = "resolvers")]
use crate::{
    JsonWriter, Output,
    resolver_utils::Returned,
    types::bytes::{Kept, write},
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
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_bytes(value)
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        <crate::Bytes as ScalarType>::check(value).map_err(InputValueError::propagate)
    }

    fn to_value(&self) -> Value {
        Value::String(encode(self))
    }

    #[cfg(feature = "resolvers")]
    fn write_json(&self, out: &mut JsonWriter) {
        write(self, out);
    }

    #[cfg(feature = "resolvers")]
    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Kept(self).into_returned()
    }
}
