// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, collections::VecDeque};

use super::{list_qualified_type_name, list_type_info, list_type_name, list_value, read_list};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, List, Supplied, View, from_read},
};

impl<T: InputType> InputType for VecDeque<T> {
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

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        let mut items = Self::default();
        read_list::<T, Self>(value, |item| items.push_back(item))?;
        Ok(items)
    }

    fn to_value(&self) -> crate::Result<Value> {
        list_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<T: OutputType> OutputType for VecDeque<T> {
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

impl<T: Output> List for VecDeque<T> {
    fn at(&self, index: usize) -> View<'_> {
        match self.get(index) {
            Some(item) => item.view(),
            None => View::null(),
        }
    }
}

impl<T: Output> Output for VecDeque<T> {
    fn view(&self) -> View<'_> {
        View::list(self, self.len())
    }
}
