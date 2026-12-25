// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, sync::Arc};

use super::{list_qualified_type_name, list_type_info, list_type_name, list_value, read_list};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, Supplied, View, from_read},
};

impl<'a, T: OutputType + 'a> OutputType for &'a [T] {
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

macro_rules! impl_output_slice_for_smart_ptr {
    ($ty:ty) => {
        impl<T: OutputType> OutputType for $ty {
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
    };
}

impl_output_slice_for_smart_ptr!(Box<[T]>);
impl_output_slice_for_smart_ptr!(Arc<[T]>);

macro_rules! impl_input_slice_for_smart_ptr {
    ($ty:ty) => {
        impl<T: InputType> InputType for $ty {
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
                let mut items = Vec::new();
                read_list::<T, Self>(value, |item| items.push(item))?;
                Ok(items.into())
            }

            fn to_value(&self) -> crate::Result<Value> {
                list_value(self.iter())
            }

            fn as_raw_value(&self) -> Option<&Self::RawValueType> {
                Some(self)
            }
        }
    };
}

impl_input_slice_for_smart_ptr!(Box<[T]>);
impl_input_slice_for_smart_ptr!(Arc<[T]>);

impl<T: Output> Output for &[T] {
    fn view(&self) -> View<'_> {
        View::slice(self)
    }
}

impl<T: Output> Output for Box<[T]> {
    fn view(&self) -> View<'_> {
        View::slice(self)
    }
}

impl<T: Output> Output for Arc<[T]> {
    fn view(&self) -> View<'_> {
        View::slice(self)
    }
}
