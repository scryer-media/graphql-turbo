use std::borrow::Cow;

use super::{for_each_item, list_qualified_type_name, list_type_info, list_type_name, list_value};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, View, from_read},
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

    #[inline]
    fn parse(mut value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut value))
    }

    fn read_value(value: &mut Option<Value>) -> Result<Self, Box<InputErrorParts>> {
        let mut items = Self::new();
        let mut each = |value: &mut Option<Value>| match T::read_value(value) {
            Ok(item) => {
                items.push(item);
                None
            }
            Err(error) => Some(error),
        };
        match for_each_item(value, Self::type_name, T::type_name, &mut each) {
            None => Ok(items),
            Some(error) => Err(error),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        list_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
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

impl<T: Output> Output for Vec<T> {
    fn view(&self) -> View<'_> {
        View::slice(self)
    }
}
