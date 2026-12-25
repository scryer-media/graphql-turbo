use std::borrow::Cow;

use crate::{
    InputType, InputValueError, InputValueResult, Output, OutputType, Value, registry,
    resolver_utils::{Returned, View},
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

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        // The value is moved on as it is, so there is none to drop here.
        match not_null(value) {
            None => Ok(None),
            value => match T::parse(value) {
                Ok(value) => Ok(Some(value)),
                Err(err) => Err(InputValueError::from_parts(err.parts)),
            },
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

/// The value unless it is `null` or left out.
#[inline(never)]
fn not_null(value: Option<Value>) -> Option<Value> {
    value.filter(|value| !matches!(value, Value::Null))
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
