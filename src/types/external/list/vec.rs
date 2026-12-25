use std::borrow::Cow;

use super::{
    Items, for_each_item, list_qualified_type_name, list_type_info, list_type_name, list_value,
};
use crate::{
    InputType, InputValueError, InputValueResult, Output, OutputType, Value,
    error::InputErrorParts,
    registry,
    resolver_utils::{List, View},
};

impl<T: InputType> InputType for Vec<T> {
    type RawValueType = Self;

    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::List(T::TYPE_REF));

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
        let mut items = Self::new();
        match for_each_item(value, Self::type_name, &mut items) {
            Ok(()) => Ok(items),
            Err(parts) => Err(InputValueError::from_parts(parts)),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        list_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}

impl<T: InputType> Items for Vec<T> {
    fn add(&mut self, value: Value) -> Result<(), Box<InputErrorParts>> {
        match T::parse(Some(value)) {
            Ok(item) => {
                self.push(item);
                Ok(())
            }
            Err(err) => Err(err
                .parts
                .propagated(T::type_name, <Self as InputType>::type_name)),
        }
    }
}

impl<T: OutputType> OutputType for Vec<T> {
    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::List(T::TYPE_REF));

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

impl<T: Output> List for Vec<T> {
    fn at(&self, index: usize) -> View<'_> {
        // Not `get`, which is two more functions for each type.
        self.as_slice()[index].view()
    }
}

impl<T: Output> Output for Vec<T> {
    fn view(&self) -> View<'_> {
        View::list(self, self.as_slice().len())
    }
}
