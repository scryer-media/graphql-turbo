// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, mem::take};

use graphql_turbo_value::Node;

use crate::{
    InputType, InputValueError, InputValueResult, JsonWriter, Output, OutputType, Scalar,
    ScalarType, Value, registry,
    registry::{KnownScalar, Registry},
    resolver_utils::{InputErrorParts, Returned, Shown, Shows, Source, Supplied, View, from_read},
};

/// The `String` scalar type represents textual data, represented as UTF-8
/// character sequences. The String type is most often used by GraphQL to
/// represent free-form human-readable text.
#[Scalar(internal)]
impl ScalarType for String {
    const KNOWN: Option<KnownScalar> = Some(KnownScalar::String);

    const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(s),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(s.clone()),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::String(_) => Ok(()),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    #[inline]
    fn parse_node(value: Node<'_>) -> Option<Self> {
        value.text().map(str::to_owned)
    }

    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(self);
    }

    fn scalar_view(&self) -> View<'_> {
        View::string(self)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::value(Value::String(self))
    }
}

macro_rules! impl_input_string_for_smart_ptr {
    ($ty:ty) => {
        impl InputType for $ty {
            type RawValueType = Self;

            fn type_name() -> Cow<'static, str> {
                Cow::Borrowed("String")
            }

            fn create_type_info(registry: &mut Registry) -> registry::Text {
                <String as OutputType>::create_type_info(registry)
            }

            fn parse(value: Option<Value>) -> InputValueResult<Self> {
                from_read(Self::read_value(&mut Supplied::from(value)))
            }

            fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
                match &mut value.from {
                    Source::Lent(Value::String(s)) => Ok(s.as_str().into()),
                    Source::Owned(Value::String(s)) => Ok(take(s).into()),
                    Source::Json(node) if let Some(text) = node.text() => Ok(text.into()),
                    _ => Err(value.unexpected(<Self as InputType>::type_name())),
                }
            }

            fn to_value(&self) -> crate::Result<Value> {
                Ok(Value::String(self.to_string()))
            }

            fn as_raw_value(&self) -> Option<&Self::RawValueType> {
                Some(self)
            }
        }
    };
}

impl_input_string_for_smart_ptr!(Box<str>);
impl_input_string_for_smart_ptr!(std::sync::Arc<str>);

impl OutputType for str {
    const SHOWS: Shows<Self> = Shows::text();

    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("String")
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <String as OutputType>::create_type_info(registry)
    }
}

impl Output for str {
    fn view(&self) -> View<'_> {
        View::string(self)
    }
}
