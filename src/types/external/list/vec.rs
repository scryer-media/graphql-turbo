use std::borrow::Cow;

use super::{list_qualified_type_name, list_type_info, list_type_name, parse_list};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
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
        parse_list(value, |item| items.push(item))?;
        Ok(items)
    }

    fn to_value(&self) -> Value {
        Value::List(self.iter().map(InputType::to_value).collect())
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

impl<T: Output> List for Vec<T> {
    fn len(&self) -> usize {
        self.as_slice().len()
    }

    fn at(&self, index: usize) -> View<'_> {
        match self.get(index) {
            Some(item) => item.view(),
            None => View::null(),
        }
    }
}

impl<T: Output> Output for Vec<T> {
    fn view(&self) -> View<'_> {
        View::list(self)
    }
}
