// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use secrecy::{ExposeSecret, SecretBox, SecretString, zeroize::Zeroize};

use crate::{
    InputType, InputValueResult, Value, registry,
    resolver_utils::{InputErrorParts, Supplied, from_read},
};

/// The error without the value, for a secret of a type with the same name.
fn hidden(mut error: Box<InputErrorParts>, name: Cow<'static, str>) -> Box<InputErrorParts> {
    error.hide_value();
    error.propagated(name.clone(), name)
}

impl<T: InputType + Zeroize> InputType for SecretBox<T> {
    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef = T::TYPE_REF.secret();

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        match T::read_value(value) {
            Ok(value) => Ok(SecretBox::new(Box::new(value))),
            Err(error) => Err(hidden(error, T::type_name())),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        self.expose_secret().as_raw_value()
    }
}

impl InputType for SecretString {
    /// What a validator gets: not the text, which the validator has to ask for.
    type RawValueType = Self;

    const TYPE_REF: registry::TypeRef = <String as InputType>::TYPE_REF.secret();

    fn type_name() -> Cow<'static, str> {
        String::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        String::qualified_type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        String::create_type_info(registry)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        match String::read_value(value) {
            Ok(value) => Ok(SecretString::from(value)),
            Err(error) => Err(hidden(error, String::type_name())),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}
