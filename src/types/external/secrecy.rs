use std::borrow::Cow;

use secrecy::{ExposeSecret, SecretBox, SecretString, zeroize::Zeroize};

use crate::{InputType, InputValueResult, Value, registry};

impl<T: InputType + Zeroize> InputType for SecretBox<T> {
    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef =
        registry::TypeRef::new(&registry::TypeRefKind::Secret(T::TYPE_REF));

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        T::parse(value)
            .map(|value| SecretBox::new(Box::new(value)))
            .map_err(|err| err.hide_value().propagate())
    }

    fn to_value(&self) -> crate::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        self.expose_secret().as_raw_value()
    }
}

impl InputType for SecretString {
    /// What a validator gets: not the text, which the validator has to ask for.
    type RawValueType = Self;

    const TYPE_REF: registry::TypeRef = registry::TypeRef::new(&registry::TypeRefKind::Secret(
        <String as InputType>::TYPE_REF,
    ));

    fn type_name() -> Cow<'static, str> {
        String::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        String::qualified_type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        String::create_type_info(registry)
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        String::parse(value)
            .map(SecretString::from)
            .map_err(|err| err.hide_value().propagate())
    }

    fn to_value(&self) -> crate::Result<Value> {
        Ok(Value::Null)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        Some(self)
    }
}
