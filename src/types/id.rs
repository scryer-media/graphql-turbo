// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    num::ParseIntError,
    ops::{Deref, DerefMut},
};

use graphql_turbo_value::{ConstValue, Node, Seen};

use crate::{
    InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value,
    members::transparent,
    registry::KnownScalar,
    resolver_utils::{Returned, Shown, View},
};

/// ID scalar
///
/// The input is a `&str`, `String`, `usize` or `uuid::UUID`, and the output is
/// a string.
#[derive(Clone, Ord, PartialOrd, Eq, PartialEq, Hash, Debug, Default)]
pub struct ID(pub String);

transparent!(ID);

impl AsRef<str> for ID {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

impl Deref for ID {
    type Target = String;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ID {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<String> for ID {
    /// Takes over the text as it is.
    fn from(value: String) -> Self {
        ID(value)
    }
}

macro_rules! from_values {
    ($($ty:ty),*) => {
        $(
            impl From<$ty> for ID {
                fn from(value: $ty) -> Self {
                    ID(value.to_string())
                }
            }
         )*
    };
}

from_values!(
    &str, &String, char, i8, i16, i32, i64, i128, u8, u16, u32, u64, u128, isize, usize
);

#[cfg(feature = "uuid")]
from_values!(uuid::Uuid);

impl From<Box<str>> for ID {
    fn from(value: Box<str>) -> Self {
        ID(value.into_string())
    }
}

impl From<Cow<'_, str>> for ID {
    fn from(value: Cow<'_, str>) -> Self {
        ID(value.into_owned())
    }
}

impl From<ID> for String {
    fn from(id: ID) -> Self {
        id.0
    }
}

impl From<ID> for ConstValue {
    fn from(id: ID) -> Self {
        ConstValue::String(id.0)
    }
}

macro_rules! try_from_integers {
    ($($ty:ty),*) => {
        $(
           impl TryFrom<ID> for $ty {
                type Error = ParseIntError;

                fn try_from(id: ID) -> Result<Self, Self::Error> {
                    id.0.parse()
                }
            }
         )*
    };
}

try_from_integers!(
    i8, i16, i32, i64, i128, u8, u16, u32, u64, u128, isize, usize
);

#[cfg(feature = "uuid")]
impl TryFrom<ID> for uuid::Uuid {
    type Error = uuid::Error;

    fn try_from(id: ID) -> Result<Self, Self::Error> {
        uuid::Uuid::parse_str(&id.0)
    }
}

impl PartialEq<&str> for ID {
    fn eq(&self, other: &&str) -> bool {
        self.0.as_str() == *other
    }
}

#[Scalar(internal, name = "ID")]
impl ScalarType for ID {
    const KNOWN: Option<KnownScalar> = Some(KnownScalar::Id);

    const SHOWN: Shown<Self> = Shown::<Self>::DIRECT;

    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::Number(n) if let Some(n) = n.as_i64() => Ok(ID(n.to_string())),
            Value::String(s) => Ok(ID(s)),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(ID(s.clone())),
            _ => Self::parse(value.clone()),
        }
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        match value {
            Value::Number(n) if n.is_i64() => Ok(()),
            Value::String(_) => Ok(()),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn parse_node(value: Node<'_>) -> Option<Self> {
        match value.seen() {
            Seen::String(text) => Some(Self(text.to_owned())),
            Seen::Number(number) => Some(Self(number.as_i64()?.to_string())),
            Seen::Null
            | Seen::Boolean(_)
            | Seen::Enum(_)
            | Seen::List
            | Seen::Object
            | Seen::Opaque => None,
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.clone())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.string(&self.0);
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        // The text is not copied.
        Returned::view(View::value(Value::String(self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::ID;

    #[test]
    fn a_string_is_taken_over() {
        let text = String::from("a7b3");
        let at = text.as_ptr();
        let id = ID::from(text);
        assert_eq!(id.0.as_ptr(), at);
        assert_eq!(id, "a7b3");
    }

    #[test]
    fn anything_else_is_written_as_text() {
        let text = String::from("a7b3");
        assert_eq!(ID::from(&text), "a7b3");
        assert_eq!(ID::from(text.as_str()), "a7b3");
        assert_eq!(ID::from(std::borrow::Cow::Borrowed(text.as_str())), "a7b3");
        assert_eq!(ID::from(12_u64), "12");
    }
}
