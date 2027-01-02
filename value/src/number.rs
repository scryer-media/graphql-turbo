// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    fmt::{self, Display, Formatter},
    hash::{Hash, Hasher},
    str::FromStr,
};

#[cfg(feature = "serde_json")]
use serde_core::de::Error as _;
use serde_core::{Deserialize, Deserializer, Serialize, Serializer, de::Visitor};

use crate::SerializerError;

/// A number: a signed integer, an unsigned integer or a finite float.
///
/// Integers that fit in an `i64` or a `u64` are kept exactly. Any other number
/// is the `f64` closest to it. Text of a number that is too big for an `f64`
/// is refused, see [`ParseNumberError::OutOfRange`].
///
/// A number without a fraction that was written with one is still a float:
/// `1` and `1.0` are not equal.
///
/// A negative zero that is read from JSON is the float `0.0`, and the integer
/// zero as well: `-0` is an integer, and JSON libraries make a float of it. Not all
/// of them keep its sign, so the same goes for `-0.0` and `0.0`.
#[derive(Clone, Copy)]
pub struct Number(N);

#[derive(Clone, Copy)]
enum N {
    /// Not negative.
    Unsigned(u64),
    /// Always less than zero.
    Negative(i64),
    /// Always finite.
    Float(f64),
    /// The float zero of a JSON library, which may be the integer `-0`.
    Zero,
}

impl Number {
    /// The float as a number, or `None` when it is infinite or not a number.
    #[inline]
    #[must_use]
    pub fn from_f64(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(N::Float(value)))
    }

    /// Whether this is an integer that fits in an `i64`.
    #[inline]
    #[must_use]
    pub fn is_i64(&self) -> bool {
        self.as_i64().is_some()
    }

    /// Whether this is an integer that fits in a `u64`.
    #[inline]
    #[must_use]
    pub fn is_u64(&self) -> bool {
        self.as_u64().is_some()
    }

    /// Whether this is a float rather than an integer.
    #[inline]
    #[must_use]
    pub fn is_f64(&self) -> bool {
        matches!(self.0, N::Float(_))
    }

    /// The integer, if it is one and fits in an `i64`.
    #[inline]
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self.0 {
            N::Unsigned(value) => i64::try_from(value).ok(),
            N::Negative(value) => Some(value),
            N::Float(_) => None,
            N::Zero => Some(0),
        }
    }

    /// The integer, if it is one and fits in a `u64`.
    #[inline]
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self.0 {
            N::Unsigned(value) => Some(value),
            N::Negative(_) | N::Float(_) => None,
            N::Zero => Some(0),
        }
    }

    /// The `f64` closest to the number. Never `None`.
    #[inline]
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        Some(match self.0 {
            N::Unsigned(value) => value as f64,
            N::Negative(value) => value as f64,
            N::Float(value) => value,
            N::Zero => 0.0,
        })
    }

    /// A float that was read, without the sign of a negative zero.
    #[inline]
    pub(crate) fn read_f64(value: f64) -> Option<Self> {
        Self::from_f64(value + 0.0)
    }

    /// The number for a float that a JSON library hands over.
    #[inline]
    pub(crate) fn visited_f64(value: f64) -> Option<Self> {
        if value == 0.0 {
            return Some(Self(N::Zero));
        }
        Self::from_f64(value)
    }

    /// Whether it is the zero of [`visited_f64`](Self::visited_f64), which is an integer too.
    #[cfg(feature = "serde_json")]
    pub(crate) fn is_read_zero(&self) -> bool {
        matches!(self.0, N::Zero)
    }

    pub(crate) fn visit<'de, V: Visitor<'de>, E: serde_core::de::Error>(
        self,
        visitor: V,
    ) -> Result<V::Value, E> {
        match self.0 {
            N::Unsigned(value) => visitor.visit_u64(value),
            N::Negative(value) => visitor.visit_i64(value),
            N::Float(value) => visitor.visit_f64(value),
            N::Zero => visitor.visit_f64(0.0),
        }
    }

    /// The number as JSON writes it.
    pub(crate) fn with_text<R>(&self, write: impl FnOnce(&str) -> R) -> R {
        match self.0 {
            N::Unsigned(value) => write(itoa::Buffer::new().format(value)),
            N::Negative(value) => write(itoa::Buffer::new().format(value)),
            N::Float(value) => write(zmij::Buffer::new().format_finite(value)),
            N::Zero => write("0.0"),
        }
    }
}

macro_rules! from_unsigned {
    ($($ty:ty),*) => {$(
        impl From<$ty> for Number {
            #[inline]
            fn from(value: $ty) -> Self {
                Self(N::Unsigned(value as u64))
            }
        }
    )*};
}

macro_rules! from_signed {
    ($($ty:ty),*) => {$(
        impl From<$ty> for Number {
            #[inline]
            fn from(value: $ty) -> Self {
                match u64::try_from(value) {
                    Ok(value) => Self(N::Unsigned(value)),
                    Err(_) => Self(N::Negative(value as i64)),
                }
            }
        }
    )*};
}

from_unsigned!(u8, u16, u32, u64, usize);
from_signed!(i8, i16, i32, i64, isize);

impl TryFrom<f64> for Number {
    type Error = SerializerError;

    #[inline]
    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::from_f64(value).ok_or_else(|| SerializerError::not_finite(value))
    }
}

impl TryFrom<f32> for Number {
    type Error = SerializerError;

    #[inline]
    fn try_from(value: f32) -> Result<Self, Self::Error> {
        f64::from(value).try_into()
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (N::Unsigned(a), N::Unsigned(b)) => a == b,
            (N::Negative(a), N::Negative(b)) => a == b,
            (N::Float(a), N::Float(b)) => a == b,
            (N::Zero, N::Zero) => true,
            (N::Zero, N::Float(value)) | (N::Float(value), N::Zero) => value == 0.0,
            _ => false,
        }
    }
}

// A float in a number is never NaN, the one value that does not equal itself.
impl Eq for Number {}

impl Hash for Number {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.0 {
            N::Unsigned(value) => value.hash(state),
            N::Negative(value) => value.hash(state),
            // The zeros are equal, so they have to have the same hash.
            N::Float(value) => (value + 0.0).to_bits().hash(state),
            N::Zero => 0.0_f64.to_bits().hash(state),
        }
    }
}

impl Display for Number {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.with_text(|text| f.write_str(text))
    }
}

impl fmt::Debug for Number {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "Number({self})")
    }
}

/// Why text is not a [`Number`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseNumberError {
    /// It is not written the way GraphQL and JSON write numbers.
    Invalid,
    /// It is a number, but further from zero than any `f64`.
    OutOfRange,
}

impl Display for ParseNumberError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "not a number",
            Self::OutOfRange => "number out of range",
        })
    }
}

impl std::error::Error for ParseNumberError {}

impl FromStr for Number {
    type Err = ParseNumberError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.strip_prefix('-').unwrap_or(text);
        let integer = is_number(digits.as_bytes()).ok_or(ParseNumberError::Invalid)?;
        if integer {
            if let Ok(value) = text.parse::<i64>() {
                return Ok(value.into());
            }
            if let Ok(value) = text.parse::<u64>() {
                return Ok(value.into());
            }
        }
        let value = text.parse().map_err(|_| ParseNumberError::Invalid)?;
        Self::read_f64(value).ok_or(ParseNumberError::OutOfRange)
    }
}

/// Whether this is a number without its sign, and if so, whether it is an
/// integer: `0` or digits that do not start with it, and then maybe a fraction
/// and an exponent.
fn is_number(text: &[u8]) -> Option<bool> {
    fn digits(text: &[u8]) -> Option<&[u8]> {
        let len = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
        (len > 0).then(|| text.split_at(len).1)
    }

    let mut rest = match text {
        [b'0', rest @ ..] => rest,
        _ => digits(text)?,
    };
    let integer = rest.is_empty();
    if let [b'.', after @ ..] = rest {
        rest = digits(after)?;
    }
    if let [b'e' | b'E', after @ ..] = rest {
        rest = match after {
            [b'+' | b'-', after @ ..] => digits(after)?,
            _ => digits(after)?,
        };
    }
    rest.is_empty().then_some(integer)
}

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            N::Unsigned(value) => serializer.serialize_u64(value),
            N::Negative(value) => serializer.serialize_i64(value),
            N::Float(value) => serializer.serialize_f64(value),
            N::Zero => serializer.serialize_f64(0.0),
        }
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NumberVisitor;

        impl<'de> Visitor<'de> for NumberVisitor {
            type Value = Number;

            fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str("a number")
            }

            fn visit_i64<E>(self, value: i64) -> Result<Number, E> {
                Ok(value.into())
            }

            fn visit_u64<E>(self, value: u64) -> Result<Number, E> {
                Ok(value.into())
            }

            fn visit_f64<E: serde_core::de::Error>(self, value: f64) -> Result<Number, E> {
                Number::visited_f64(value).ok_or_else(|| E::custom(ParseNumberError::OutOfRange))
            }

            #[cfg(feature = "serde_json")]
            fn visit_map<A: serde_core::de::MapAccess<'de>>(
                self,
                mut fields: A,
            ) -> Result<Number, A::Error> {
                match fields.next_key_seed(crate::serde_json_compat::AnyKey)? {
                    Some((_, true)) => {
                        let text: String = fields.next_value()?;
                        crate::serde_json_compat::number(&text).map_err(A::Error::custom)
                    }
                    _ => Err(A::Error::invalid_type(
                        serde_core::de::Unexpected::Map,
                        &self,
                    )),
                }
            }
        }

        deserializer.deserialize_any(NumberVisitor)
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, RandomState};

    use super::*;

    #[test]
    fn integers_are_exact() {
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            let number = Number::from(value);
            assert_eq!(number.as_i64(), Some(value));
            assert_eq!(number.as_u64(), u64::try_from(value).ok());
            assert_eq!(number.to_string(), value.to_string());
            assert_eq!(value.to_string().parse(), Ok(number));
            assert!(!number.is_f64());
        }
        for value in [i64::MAX as u64 + 1, u64::MAX] {
            let number = Number::from(value);
            assert!(number.is_u64() && !number.is_i64());
            assert_eq!(number.as_u64(), Some(value));
            assert_eq!(value.to_string().parse(), Ok(number));
        }
        assert_eq!(Number::from(-1_i8), Number::from(-1_isize));
        assert_eq!(Number::from(1_i8), Number::from(1_u64));
    }

    #[test]
    fn floats_come_back_as_they_were() {
        for value in [
            0.1,
            1.0,
            -9.885121999999999,
            1.7976931348623157e308,
            f64::MIN_POSITIVE,
            5e-324,
        ] {
            let number = Number::from_f64(value).unwrap();
            assert!(number.is_f64() && !number.is_i64() && !number.is_u64());
            let back: Number = number.to_string().parse().unwrap();
            assert_eq!(
                back.as_f64().map(f64::to_bits),
                Some(value.to_bits()),
                "{number}"
            );
        }
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(Number::from_f64(value), None);
        }
        assert_ne!(Number::from_f64(1.0), Some(Number::from(1)));
    }

    #[test]
    fn text_is_read_as_the_smallest_type_that_holds_it() {
        for (text, printed) in [
            ("-0", "0"),
            ("-0.0", "0.0"),
            ("0e999", "0.0"),
            ("1e-999", "0.0"),
            ("18446744073709551616", "1.8446744073709552e+19"),
            ("-9223372036854775809", "-9.223372036854776e+18"),
            ("1.5E3", "1500.0"),
            ("1e+2", "100.0"),
        ] {
            assert_eq!(text.parse::<Number>().unwrap().to_string(), printed);
        }
        for text in ["1e999", "-1e999", &"9".repeat(400)] {
            assert_eq!(text.parse::<Number>(), Err(ParseNumberError::OutOfRange));
        }
        for text in [
            "", "-", "+1", "01", "-01", "1.", ".5", "1e", "1e+", " 1", "1 ", "0x1", "inf", "NaN",
            "1_0", "--1",
        ] {
            assert_eq!(
                text.parse::<Number>(),
                Err(ParseNumberError::Invalid),
                "{text}"
            );
        }
    }

    #[test]
    fn equal_numbers_have_equal_hashes() {
        let state = RandomState::new();
        let (a, b) = (
            Number::from_f64(0.0).unwrap(),
            Number::from_f64(-0.0).unwrap(),
        );
        assert_eq!(a, b);
        assert_eq!(state.hash_one(a), state.hash_one(b));
    }
}
