use std::{borrow::Cow, sync::Arc};

use super::{list_qualified_type_name, list_type_info, list_type_name, parse_list};
use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{List, View},
};

impl<'a, T: OutputType + 'a> OutputType for &'a [T] {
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

macro_rules! impl_output_slice_for_smart_ptr {
    ($ty:ty) => {
        impl<T: OutputType> OutputType for $ty {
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
    };
}

impl_output_slice_for_smart_ptr!(Box<[T]>);
impl_output_slice_for_smart_ptr!(Arc<[T]>);

macro_rules! impl_input_slice_for_smart_ptr {
    ($ty:ty) => {
        impl<T: InputType> InputType for $ty {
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
                let mut items = Vec::new();
                parse_list(value, |item| items.push(item))?;
                Ok(items.into())
            }

            fn to_value(&self) -> Value {
                Value::List(self.iter().map(InputType::to_value).collect())
            }

            fn as_raw_value(&self) -> Option<&Self::RawValueType> {
                Some(self)
            }
        }
    };
}

impl_input_slice_for_smart_ptr!(Box<[T]>);
impl_input_slice_for_smart_ptr!(Arc<[T]>);

impl<T: Output> List for &[T] {
    fn len(&self) -> usize {
        <[T]>::len(self)
    }

    fn at(&self, index: usize) -> View<'_> {
        match self.get(index) {
            Some(item) => item.view(),
            None => View::null(),
        }
    }
}

impl<T: Output> Output for &[T] {
    fn view(&self) -> View<'_> {
        View::list(self)
    }
}

impl<T: Output> List for Box<[T]> {
    fn len(&self) -> usize {
        <[T]>::len(self)
    }

    fn at(&self, index: usize) -> View<'_> {
        match self.get(index) {
            Some(item) => item.view(),
            None => View::null(),
        }
    }
}

impl<T: Output> Output for Box<[T]> {
    fn view(&self) -> View<'_> {
        View::list(self)
    }
}

impl<T: Output> List for Arc<[T]> {
    fn len(&self) -> usize {
        <[T]>::len(self)
    }

    fn at(&self, index: usize) -> View<'_> {
        match self.get(index) {
            Some(item) => item.view(),
            None => View::null(),
        }
    }
}

impl<T: Output> Output for Arc<[T]> {
    fn view(&self) -> View<'_> {
        View::list(self)
    }
}
