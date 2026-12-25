use std::borrow::Cow;

use crate::{
    InputType, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{InputErrorParts, Returned, View, from_read},
};

impl<T: InputType> InputType for Option<T> {
    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::Nullable(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        T::create_type_info(registry);
        T::type_name()
    }

    #[inline]
    fn parse(mut value: Option<Value>) -> InputValueResult<Self> {
        from_read(Self::read_value(&mut value))
    }

    fn read_value(value: &mut Option<Value>) -> Result<Self, Box<InputErrorParts>> {
        if is_null(value) {
            return Ok(None);
        }
        match T::read_value(value) {
            Ok(value) => Ok(Some(value)),
            Err(error) => Err(error),
        }
    }

    fn to_value(&self) -> crate::Result<Value> {
        match self {
            Some(value) => value.to_value(),
            None => Ok(Value::Null),
        }
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        match self {
            Some(value) => value.as_raw_value(),
            None => None,
        }
    }
}

impl<T: OutputType> OutputType for Option<T> {
    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::Nullable(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        T::create_type_info(registry);
        T::type_name()
    }
}

impl<T: Output> Output for Option<T> {
    fn view(&self) -> View<'_> {
        match self {
            Some(value) => value.view().nullable(),
            None => View::null(),
        }
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        match self {
            Some(value) => value.into_returned().nullable(),
            None => Returned::view(View::null()),
        }
    }
}

#[inline(never)]
fn is_null(value: &Option<Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

#[cfg(test)]
mod tests {
    use crate::InputType;

    #[test]
    fn test_optional_type() {
        assert_eq!(Option::<i32>::type_name(), "Int");
        assert_eq!(Option::<i32>::qualified_type_name(), "Int");
        assert_eq!(&Option::<i32>::type_name(), "Int");
        assert_eq!(&Option::<i32>::qualified_type_name(), "Int");
    }
}
