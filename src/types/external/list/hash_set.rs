// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, collections::HashSet, hash::Hash};

use super::{list_qualified_type_name, list_type_info, list_type_name, list_value, read_list};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, Supplied, View, from_read},
};

impl<T: InputType + Hash + Eq> InputType for HashSet<T> {
    type RawValueType = Self;

    const HAS_ORDER: bool = false;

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

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        let mut items = Self::default();
        read_list::<T, Self>(value, |item| {
            items.insert(item);
        })?;
        Ok(items)
    }

    fn to_value(&self) -> crate::Result<Value> {
        list_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<T: OutputType + Hash + Eq> OutputType for HashSet<T> {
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

impl<T: Output + Hash + Eq> Output for HashSet<T> {
    fn view(&self) -> View<'_> {
        View::items(self.iter().map(Output::view))
    }
}
