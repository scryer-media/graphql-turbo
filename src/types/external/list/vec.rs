// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use super::{list_qualified_type_name, list_type_info, list_type_name};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, Reads, Shows, Supplied, View, from_read, layout},
};

impl<T: InputType> InputType for Vec<T> {
    const READS: Reads<Self> = Reads::vec();

    type RawValueType = Self;

    const TYPE_REF: registry::TypeRef = T::TYPE_REF.list();

    fn type_name() -> Cow<'static, str> {
        list_type_name(T::qualified_type_name)
    }

    fn qualified_type_name() -> registry::Text {
        list_qualified_type_name(T::qualified_type_name)
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        list_type_info(registry, T::create_type_info, T::qualified_type_name)
    }

    #[inline]
    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    #[inline]
    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        layout::read(value)
    }

    #[inline]
    fn to_value(&self) -> crate::Result<Value> {
        layout::write(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<T: OutputType> OutputType for Vec<T> {
    const SHOWS: Shows<Self> = Shows::vec();

    const TYPE_REF: registry::TypeRef = T::TYPE_REF.list();

    fn type_name() -> Cow<'static, str> {
        list_type_name(T::qualified_type_name)
    }

    fn qualified_type_name() -> registry::Text {
        list_qualified_type_name(T::qualified_type_name)
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        list_type_info(registry, T::create_type_info, T::qualified_type_name)
    }
}

impl<T: Output> Output for Vec<T> {
    fn view(&self) -> View<'_> {
        View::slice(self)
    }
}
