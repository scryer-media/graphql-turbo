// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Everything that knows the types of `serde_json`.

use std::fmt::{self, Formatter};

use serde_core::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, Error, Visitor},
};

use crate::{ConstValue, Name, Number, Value, Variables};

/// The name of the field that `serde_json` hands numbers over in when its
/// `arbitrary_precision` feature is enabled, which any other crate may do. It
/// has to be the same as in
/// <https://github.com/serde-rs/json/blob/b48b9a3a0c09952579e98c8940fe0d1ee4aae588/src/number.rs#L18>.
pub(crate) const NUMBER_TOKEN: &str = "$serde_json::private::Number";

/// The same for a `RawValue`, see
/// <https://github.com/serde-rs/json/blob/b48b9a3a0c09952579e98c8940fe0d1ee4aae588/src/raw.rs#L292>.
#[cfg(feature = "raw_value")]
pub(crate) const RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";

/// Reads a key, and tells whether it is the [`NUMBER_TOKEN`] that `serde_json` gives to a
/// number, and not a key of the text that is the same.
///
/// It asks for a struct with a string in it. A key of the text is one, and is handed over
/// as that. What `serde_json` gives to a number is a string and nothing else, whatever it
/// is asked for.
pub(crate) struct AnyKey;

impl<'de> DeserializeSeed<'de> for AnyKey {
    type Value = (Name, bool);

    #[inline]
    fn deserialize<D: Deserializer<'de>>(self, key: D) -> Result<Self::Value, D::Error> {
        key.deserialize_newtype_struct("Name", self)
    }
}

impl<'de> Visitor<'de> for AnyKey {
    type Value = (Name, bool);

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    #[inline]
    fn visit_newtype_struct<D: Deserializer<'de>>(self, key: D) -> Result<Self::Value, D::Error> {
        Ok((Name::deserialize(key)?, false))
    }

    #[inline]
    fn visit_str<E: Error>(self, key: &str) -> Result<Self::Value, E> {
        Ok((Name::new(key), key == NUMBER_TOKEN))
    }
}

/// The number that is behind [`NUMBER_TOKEN`].
pub(crate) fn number(text: &str) -> Result<Number, crate::ParseNumberError> {
    let number: Number = text.parse()?;
    // As without the feature.
    let zero = number.is_f64() || text == "-0";
    Ok(number
        .as_f64()
        .filter(|value| zero && *value == 0.0)
        .and_then(Number::visited_f64)
        .unwrap_or(number))
}

macro_rules! convert {
    ($ty:ident) => {
        impl $ty {
            /// Attempt to convert the value into JSON. This is equivalent to
            /// the `TryFrom` implementation.
            ///
            /// # Errors
            ///
            /// Fails if serialization fails (see enum docs for more info).
            pub fn into_json(self) -> serde_json::Result<serde_json::Value> {
                self.try_into()
            }

            /// Attempt to convert JSON into a value. This is equivalent to the
            /// `TryFrom` implementation.
            ///
            /// # Errors
            ///
            /// Fails if deserialization fails (see enum docs for more info).
            pub fn from_json(json: serde_json::Value) -> serde_json::Result<Self> {
                json.try_into()
            }
        }

        impl TryFrom<serde_json::Value> for $ty {
            type Error = serde_json::Error;

            fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
                Self::deserialize(value)
            }
        }

        impl TryFrom<$ty> for serde_json::Value {
            type Error = serde_json::Error;

            fn try_from(value: $ty) -> Result<Self, Self::Error> {
                serde_json::to_value(value)
            }
        }
    };
}

convert!(ConstValue);
convert!(Value);

impl Variables {
    /// Get the values from a JSON value.
    ///
    /// If the value is not a map or the keys of a map are not valid GraphQL
    /// names, then no variables will be returned.
    #[must_use]
    pub fn from_json(value: serde_json::Value) -> Self {
        ConstValue::from_json(value)
            .map(Self::from_value)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use serde::Serialize;
    use serde_core::de::value::{Error, MapDeserializer};

    use super::*;
    use crate::to_value;

    // What `arbitrary_precision` does, without turning it on for every other
    // test.
    fn read<T: for<'de> Deserialize<'de>>(number: &str) -> Result<T, Error> {
        T::deserialize(MapDeserializer::new([(NUMBER_TOKEN, number)].into_iter()))
    }

    #[test]
    fn arbitrary_precision_numbers_are_numbers() {
        for text in ["12.34", "-0.5", "5", "18446744073709551616", "0.0"] {
            let number: Number = text.parse().unwrap();
            assert_eq!(read(text), Ok(number));
            assert_eq!(read(text), Ok(ConstValue::Number(number)));
            assert_eq!(read(text), Ok(Value::Number(number)));
        }
        for text in ["-0", "-0.0", "0.0"] {
            let number: Number = read(text).unwrap();
            assert_eq!(Some(number), Number::from_f64(0.0));
            assert_eq!(number.as_i64(), Some(0));
        }
        assert!(read::<ConstValue>("1e999").is_err());
        assert!(read::<Value>("1e999").is_err());

        #[derive(Serialize)]
        #[serde(rename = "$serde_json::private::Number")]
        struct Written {
            #[serde(rename = "$serde_json::private::Number")]
            number: &'static str,
        }
        assert_eq!(
            to_value([Written { number: "-0.5" }]).unwrap(),
            ConstValue::List(ConstValue::from_f64(-0.5).into_iter().collect())
        );
    }

    #[test]
    fn json_values_are_converted_both_ways() {
        let json = serde_json::json!({
            "int": -1,
            "max": u64::MAX,
            "float": 0.1,
            "list": [null, true, "text"],
        });
        let value = ConstValue::from_json(json.clone()).unwrap();
        assert_eq!(
            value.clone().into_value().unwrap(),
            json.clone().try_into().unwrap()
        );
        assert_eq!(value.into_json().unwrap(), json);
        assert_eq!(Variables::from_json(json).len(), 4);
        assert_eq!(Variables::from_json(1.into()), Variables::default());
    }
}
