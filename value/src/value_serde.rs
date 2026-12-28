// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{self, Formatter};

use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as DeError, MapAccess, SeqAccess, Visitor},
    ser::SerializeMap,
};

use crate::{ConstValue, Name, Number, SerializerError, Value, hash::IndexMap};

/// A key of a map.
struct Key {
    name: Name,
    /// Whether it is of `serde_json` and not of the text.
    #[cfg(feature = "serde_json")]
    is_number: bool,
}

#[inline]
fn next_key<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<Key>, A::Error> {
    #[cfg(feature = "serde_json")]
    {
        let key = map.next_key_seed(crate::serde_json_compat::AnyKey)?;
        Ok(key.map(|(name, is_number)| Key { name, is_number }))
    }
    #[cfg(not(feature = "serde_json"))]
    {
        Ok(map.next_key()?.map(|name| Key { name }))
    }
}

/// The most items that a list or a map has room for before one is read. What gives them may
/// say any number.
const STATED: usize = 16;

/// Reads a list. A request may have lots of lists with one item each, which stay as they
/// are, so none has room for more than it has.
fn list<'de, T: Deserialize<'de>, A: SeqAccess<'de>>(mut from: A) -> Result<Vec<T>, A::Error> {
    let mut items = Vec::with_capacity(from.size_hint().map_or(0, |stated| stated.min(STATED)));
    while let Some(item) = from.next_element()? {
        items.push(item);
    }
    items.shrink_to_fit();
    Ok(items)
}

fn new_map<'de, T, A: MapAccess<'de>>(from: &A) -> IndexMap<Name, T> {
    let room = from.size_hint().map_or(0, |stated| stated.min(STATED));
    IndexMap::with_capacity_and_hasher(room, Default::default())
}

impl Serialize for ConstValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            ConstValue::Null => serializer.serialize_none(),
            ConstValue::Number(v) => v.serialize(serializer),
            ConstValue::String(v) => serializer.serialize_str(v),
            ConstValue::Boolean(v) => serializer.serialize_bool(*v),
            ConstValue::Binary(v) => serializer.serialize_bytes(v),
            ConstValue::Enum(v) => serializer.serialize_str(v),
            ConstValue::List(v) => v.serialize(serializer),
            #[cfg(feature = "json")]
            ConstValue::Rendered(v) => v.serialize(serializer),
            ConstValue::Object(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ConstValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = ConstValue;

            #[inline]
            fn expecting(&self, formatter: &mut Formatter) -> fmt::Result {
                formatter.write_str("any valid value")
            }

            #[inline]
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Boolean(v))
            }

            #[inline]
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Number(v.into()))
            }

            #[inline]
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Number(v.into()))
            }

            #[inline]
            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Number::visited_f64(v)
                    .map(ConstValue::Number)
                    .ok_or_else(|| E::custom(SerializerError::not_finite(v)))
            }

            #[inline]
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::String(v.to_string()))
            }

            #[inline]
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::String(v))
            }

            #[inline]
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Binary(v.to_vec().into()))
            }

            #[inline]
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Binary(v.into()))
            }

            #[inline]
            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Null)
            }

            #[inline]
            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                Deserialize::deserialize(deserializer)
            }

            #[inline]
            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(ConstValue::Null)
            }

            fn visit_seq<A>(self, visitor: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                list(visitor).map(ConstValue::List)
            }

            fn visit_map<A>(self, mut visitor: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut map = new_map(&visitor);
                #[cfg(feature = "serde_json")]
                let mut is_number = false;
                while let Some(key) = next_key(&mut visitor)? {
                    #[cfg(feature = "serde_json")]
                    {
                        is_number |= key.is_number;
                    }
                    map.insert(key.name, visitor.next_value()?);
                }

                #[cfg(feature = "serde_json")]
                if is_number
                    && map.len() == 1
                    && let Some(ConstValue::String(number)) =
                        map.get(crate::serde_json_compat::NUMBER_TOKEN)
                {
                    return crate::serde_json_compat::number(number)
                        .map(ConstValue::Number)
                        .map_err(DeError::custom);
                }

                map.shrink_to_fit();
                Ok(ConstValue::Object(map))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

#[derive(Debug)]
struct SerdeVariable(Name);

impl Serialize for SerdeVariable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_map(Some(1))?;
        s.serialize_entry("$var", &self.0)?;
        s.end()
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Variable(name) => SerdeVariable(name.clone()).serialize(serializer),
            Value::Null => serializer.serialize_none(),
            Value::Number(v) => v.serialize(serializer),
            Value::String(v) => serializer.serialize_str(v),
            Value::Boolean(v) => serializer.serialize_bool(*v),
            Value::Binary(v) => serializer.serialize_bytes(v),
            Value::Enum(v) => serializer.serialize_str(v),
            Value::List(v) => v.serialize(serializer),
            Value::Object(v) => v.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = Value;

            #[inline]
            fn expecting(&self, formatter: &mut Formatter) -> fmt::Result {
                formatter.write_str("any valid value")
            }

            #[inline]
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Boolean(v))
            }

            #[inline]
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Number(v.into()))
            }

            #[inline]
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Number(v.into()))
            }

            #[inline]
            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Number::visited_f64(v)
                    .map(Value::Number)
                    .ok_or_else(|| E::custom(SerializerError::not_finite(v)))
            }

            #[inline]
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::String(v.to_string()))
            }

            #[inline]
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::String(v))
            }

            #[inline]
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Binary(v.to_vec().into()))
            }

            #[inline]
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Binary(v.into()))
            }

            #[inline]
            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Null)
            }

            #[inline]
            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                Deserialize::deserialize(deserializer)
            }

            #[inline]
            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: DeError,
            {
                Ok(Value::Null)
            }

            fn visit_seq<A>(self, visitor: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                list(visitor).map(Value::List)
            }

            fn visit_map<A>(self, mut visitor: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut map = new_map(&visitor);
                #[cfg(feature = "serde_json")]
                let mut is_number = false;
                while let Some(key) = next_key(&mut visitor)? {
                    #[cfg(feature = "serde_json")]
                    {
                        is_number |= key.is_number;
                    }
                    match visitor.next_value()? {
                        Value::String(value) if key.name == "$var" => {
                            return Ok(Value::Variable(Name::new(value)));
                        }
                        value => {
                            map.insert(key.name, value);
                        }
                    }
                }

                #[cfg(feature = "serde_json")]
                if is_number
                    && map.len() == 1
                    && let Some(Value::String(number)) =
                        map.get(crate::serde_json_compat::NUMBER_TOKEN)
                {
                    return crate::serde_json_compat::number(number)
                        .map(Value::Number)
                        .map_err(DeError::custom);
                }

                map.shrink_to_fit();
                Ok(Value::Object(map))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_serde() {
        let var = Value::Variable(Name::new("abc"));
        let s = serde_json::to_string(&var).unwrap();
        assert_eq!(s, r#"{"$var":"abc"}"#);
        assert_eq!(var, serde_json::from_str(&s).unwrap());
    }

    #[test]
    fn a_float_that_is_not_finite_has_no_value() {
        use serde::de::{IntoDeserializer, value::F64Deserializer};

        type Reader = F64Deserializer<serde::de::value::Error>;

        for float in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let message = format!("The number {float} is not finite.");
            assert_eq!(ConstValue::from_f64(float), None);
            let errors = [
                ConstValue::try_from(float).unwrap_err().to_string(),
                ConstValue::try_from(float as f32).unwrap_err().to_string(),
                Number::try_from(float).unwrap_err().to_string(),
                crate::to_value(float).unwrap_err().to_string(),
            ];
            assert_eq!(errors, [message.as_str(); 4]);
            // From a format that has such numbers.
            let reader: Reader = float.into_deserializer();
            let err = ConstValue::deserialize(reader).unwrap_err();
            assert_eq!(err.to_string(), message);
            let reader: Reader = float.into_deserializer();
            assert_eq!(Value::deserialize(reader).unwrap_err().to_string(), message);
        }
        let number = Number::from_f64(1.5).unwrap();
        assert_eq!(ConstValue::from(number), ConstValue::Number(number));
        assert_eq!(ConstValue::try_from(1.5_f64).unwrap(), number.into());
        assert_eq!(ConstValue::try_from(1.5_f32).unwrap(), number.into());
        assert_eq!(ConstValue::from_f64(1.5), Some(number.into()));
    }
}
