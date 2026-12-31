// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cmp::Ordering,
    fmt::{self, Display},
    hash::{Hash, Hasher},
};

use super::native::{
    NativeScalar, native_error, native_scalar, native_text, parse_text, unreadable,
};
use crate::{
    InputValueError, InputValueResult, JsonWriter, Number, ScalarType, Value,
    int_width::InputRules,
    resolver_utils::{Returned, View},
    validators::Digits,
};
#[cfg(feature = "resolvers")]
use crate::{
    budget::{text_weight, weight::weight_of_text},
    error::InputErrorParts,
    resolver_utils::Supplied,
};

/// How many digits a number may have if nothing else is set on the schema.
pub(crate) const BIG_NUMBER_DIGITS: u32 = 4096;

/// The scalar `BigInt`: an integer of any size.
///
/// It is text in a response, `"12345678901234567890"`, as few clients keep a
/// number of that size. An argument is the same text, or an integer that fits in
/// an `i64` or a `u64`. Any other number has lost digits by the time a scalar
/// gets to see it, and is refused.
///
/// There is one text for each integer: digits that do not start with a zero, with
/// a `-` before them if it is negative. It is kept as that text, and this type has
/// no arithmetic. Take the text from [`as_str`](Self::as_str) to the crate of your
/// choice, or convert to an integer type with `TryFrom`.
///
/// An argument has as many digits as
/// [`SchemaBuilder::limit_big_number_digits`](crate::SchemaBuilder::limit_big_number_digits)
/// allows.
///
/// # Examples
///
/// ```
/// use graphql_turbo::BigInt;
///
/// let total = BigInt::parse("340282366920938463463374607431768211456")?;
/// assert!(total > BigInt::from(u128::MAX));
/// assert_eq!(u64::try_from(&BigInt::from(7)), Ok(7));
/// # Ok::<_, graphql_turbo::BigIntError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BigInt(Box<str>);

/// The scalar `BigDecimal`: a decimal number of any size and precision.
///
/// It is text in a response, `"1.50"`. An argument is text, which may have an
/// exponent, or an integer that fits in an `i64` or a `u64`. Any other number is
/// refused, as it is no longer exact when a scalar gets to see it: send text.
///
/// The digits after the point are kept as they are: `1.50` is not made `1.5`. A
/// number with an exponent is written without one, so `1.50e3` is `1500`. It is
/// kept as its text, and this type has no arithmetic. Take the text from
/// [`as_str`](Self::as_str) to the crate of your choice.
///
/// Two are equal, and one is before the other, by their value: `1.50` and `1.5`
/// are equal, and have the same hash.
///
/// An argument has as many digits as
/// [`SchemaBuilder::limit_big_number_digits`](crate::SchemaBuilder::limit_big_number_digits)
/// allows, counted without an exponent.
///
/// # Examples
///
/// ```
/// use graphql_turbo::BigDecimal;
///
/// let price = BigDecimal::parse("19.90")?;
/// assert_eq!(price.to_string(), "19.90");
/// assert_eq!(price, BigDecimal::parse("1.99e1")?);
/// # Ok::<_, graphql_turbo::BigDecimalError>(())
/// ```
#[derive(Debug, Clone)]
pub struct BigDecimal(Box<str>);

native_error! {
    /// Why there is no [`BigInt`] for a text or a number, or no integer for a
    /// [`BigInt`].
    pub enum BigIntError {
        /// The text is not digits with maybe a `-` before them.
        Format => "no integer",
        /// There is a zero before the first digit.
        LeadingZero => "a leading zero",
        /// There are more digits than are allowed.
        TooManyDigits => "too many digits",
        /// It is a number that is not an integer of 64 bits.
        Inexact => "a number that is not an integer of 64 bits, send it as text",
        /// The integer type that is converted to does not have the number.
        OutOfRange => "an integer out of range",
    }
}

native_error! {
    /// Why there is no [`BigDecimal`] for a text or a number, or no integer for a
    /// [`BigDecimal`].
    pub enum BigDecimalError {
        /// The text is not a decimal number.
        Format => "no decimal number",
        /// There is a zero before the first digit.
        LeadingZero => "a leading zero",
        /// There are more digits than are allowed.
        TooManyDigits => "too many digits",
        /// It is a number that is not an integer of 64 bits.
        Inexact => "a number that is not an integer of 64 bits, send it as text",
        /// It is converted to an integer, and is none.
        Fraction => "a fraction that is not zero",
        /// The integer type that is converted to does not have the number.
        OutOfRange => "a number out of range",
    }
}

/// The digits at the start, and what is after them.
fn split_digits(text: &str) -> (&str, &str) {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    text.split_at_checked(len).unwrap_or((text, ""))
}

fn split_sign(text: &str) -> (bool, &str) {
    match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    }
}

fn has_leading_zero(digits: &str) -> bool {
    digits.len() > 1 && digits.starts_with('0')
}

fn is_zero(digits: &str) -> bool {
    digits.bytes().all(|digit| digit == b'0')
}

fn fits(digits: usize, max_digits: u32) -> bool {
    u32::try_from(digits).is_ok_and(|digits| digits <= max_digits)
}

impl BigInt {
    /// Reads the text of an integer of at most 4,096 digits, as an argument of
    /// the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, BigIntError> {
        Self::parse_with_limit(text, BIG_NUMBER_DIGITS)
    }

    /// Like [`parse`](Self::parse), with another limit.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse_with_limit(text: &str, max_digits: u32) -> Result<Self, BigIntError> {
        let (negative, digits) = split_sign(text);
        if !fits(digits.len(), max_digits) {
            return Err(BigIntError::TooManyDigits);
        }
        if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
            return Err(BigIntError::Format);
        }
        if has_leading_zero(digits) {
            return Err(BigIntError::LeadingZero);
        }
        let text = if negative && digits == "0" {
            digits
        } else {
            text
        };
        Ok(Self(text.into()))
    }

    /// The digits, with a `-` before them if it is negative.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn digits(&self) -> Digits<'_> {
        let (negative, digits) = split_sign(&self.0);
        Digits::of(negative, digits, "")
    }
}

/// A decimal number in parts, none of which is copied.
struct Decimal<'a> {
    negative: bool,
    integer: &'a str,
    fraction: &'a str,
    exponent: i64,
}

impl<'a> Decimal<'a> {
    fn parse(text: &'a str) -> Result<Self, BigDecimalError> {
        use BigDecimalError as E;

        let (negative, digits) = split_sign(text);
        let (integer, mut rest) = split_digits(digits);
        if integer.is_empty() {
            return Err(E::Format);
        }
        let mut fraction = "";
        if let Some(after) = rest.strip_prefix('.') {
            (fraction, rest) = split_digits(after);
            if fraction.is_empty() {
                return Err(E::Format);
            }
        }
        let mut exponent = 0;
        if let Some(after) = rest.strip_prefix(['e', 'E']) {
            let (below_zero, digits) = match after.strip_prefix('-') {
                Some(digits) => (true, digits),
                None => (false, after.strip_prefix('+').unwrap_or(after)),
            };
            let (digits, after) = split_digits(digits);
            rest = after;
            if digits.is_empty() {
                return Err(E::Format);
            }
            // One that is too big for this is refused for its digits.
            let size = digits.bytes().fold(0_i64, |size, digit| {
                size.saturating_mul(10)
                    .saturating_add((digit - b'0').into())
            });
            exponent = if below_zero { -size } else { size };
        }
        if !rest.is_empty() {
            return Err(E::Format);
        }
        if has_leading_zero(integer) {
            return Err(E::LeadingZero);
        }
        Ok(Self {
            negative,
            integer,
            fraction,
            exponent,
        })
    }

    fn is_zero(&self) -> bool {
        is_zero(self.integer) && is_zero(self.fraction)
    }

    /// How many digits it has after the point and before it without an exponent. If there
    /// are fewer before the point than the exponent asks for, zeros stand for the others,
    /// and so they do between the point and the first digit.
    fn places(&self) -> (i64, i64) {
        let integer = self.integer.trim_start_matches('0').len();
        let digits = match integer {
            0 => self.fraction.trim_start_matches('0').len(),
            _ => integer + self.fraction.len(),
        };
        let after = (self.fraction.len() as i64).saturating_sub(self.exponent);
        let before = (digits as i64).saturating_sub(after);
        match digits {
            0 => (after.max(0), 1),
            _ => (after.max(0), before.max(1)),
        }
    }

    /// How many digits these are, if there may be as many.
    fn size(&self, max_digits: u32) -> Option<usize> {
        let known = self.integer.len() + self.fraction.len();
        let (after, before) = self.places();
        let size = usize::try_from(after.saturating_add(before)).unwrap_or(usize::MAX);
        (fits(known, max_digits) && fits(size, max_digits)).then_some(size)
    }

    /// The text of it without an exponent.
    fn plain(&self, max_digits: u32) -> Result<Box<str>, BigDecimalError> {
        let size = self
            .size(max_digits)
            .ok_or(BigDecimalError::TooManyDigits)?;
        let (after, _) = self.places();
        let mut digits = String::with_capacity(self.integer.len() + self.fraction.len());
        digits.push_str(self.integer);
        digits.push_str(self.fraction);
        let digits = digits.trim_start_matches('0');

        let zeros = |count: usize| std::iter::repeat_n('0', count);
        let mut text = String::with_capacity(size + 2);
        if self.negative && !self.is_zero() {
            text.push('-');
        }
        // Both are below the limit now.
        let after = after as usize;
        match digits.len().checked_sub(after) {
            None | Some(0) => {
                text.push('0');
                if after > 0 {
                    text.push('.');
                    text.extend(zeros(after - digits.len()));
                    text.push_str(digits);
                }
            }
            Some(before) => {
                let (integer, fraction) = digits.split_at(before);
                text.push_str(integer);
                if fraction.is_empty() {
                    text.extend(zeros(size - before));
                } else {
                    text.push('.');
                    text.push_str(fraction);
                }
            }
        }
        Ok(text.into())
    }
}

impl BigDecimal {
    /// Reads the text of a number of at most 4,096 digits, as an argument of the
    /// scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, BigDecimalError> {
        Self::parse_with_limit(text, BIG_NUMBER_DIGITS)
    }

    /// Like [`parse`](Self::parse), with another limit. The digits are counted
    /// without an exponent: `1e3` has four.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse_with_limit(text: &str, max_digits: u32) -> Result<Self, BigDecimalError> {
        let number = Decimal::parse(text)?;
        if number.exponent != 0 || (number.negative && number.is_zero()) {
            return number.plain(max_digits).map(Self);
        }
        if !fits(number.integer.len() + number.fraction.len(), max_digits) {
            return Err(BigDecimalError::TooManyDigits);
        }
        // An exponent of zero may still be there.
        let text = text.split(['e', 'E']).next().unwrap_or(text);
        Ok(Self(text.into()))
    }

    /// The number without an exponent, with a `-` before it if it is negative.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// How many digits there are after the point.
    #[must_use]
    pub fn scale(&self) -> usize {
        self.parts().2.len()
    }

    /// Whether it is negative, and the digits before and after the point.
    fn parts(&self) -> (bool, &str, &str) {
        let (negative, digits) = split_sign(&self.0);
        let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        (negative, integer, fraction)
    }

    pub(crate) fn digits(&self) -> Digits<'_> {
        let (negative, integer, fraction) = self.parts();
        Digits::of(negative, integer, fraction)
    }

    /// The integer that it is.
    fn integer(&self) -> Result<&str, BigDecimalError> {
        let text = self.0.split('.').next().unwrap_or(&self.0);
        if is_zero(self.parts().2) {
            Ok(text)
        } else {
            Err(BigDecimalError::Fraction)
        }
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        self.digits().cmp(&other.digits())
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigDecimal {
    fn cmp(&self, other: &Self) -> Ordering {
        self.digits().cmp(&other.digits())
    }
}

impl PartialOrd for BigDecimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for BigDecimal {
    fn eq(&self, other: &Self) -> bool {
        self.digits() == other.digits()
    }
}

impl Eq for BigDecimal {}

impl Hash for BigDecimal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.digits().hash(state);
    }
}

macro_rules! integers {
    ($($ty:ident)*) => {$(
        impl From<$ty> for BigInt {
            fn from(value: $ty) -> Self {
                Self(value.to_string().into())
            }
        }

        impl From<$ty> for BigDecimal {
            fn from(value: $ty) -> Self {
                Self(value.to_string().into())
            }
        }

        impl TryFrom<&BigInt> for $ty {
            type Error = BigIntError;

            fn try_from(value: &BigInt) -> Result<Self, Self::Error> {
                value.0.parse().map_err(|_| BigIntError::OutOfRange)
            }
        }

        /// If there is no fraction, or only zeros in it.
        impl TryFrom<&BigDecimal> for $ty {
            type Error = BigDecimalError;

            fn try_from(value: &BigDecimal) -> Result<Self, Self::Error> {
                value.integer()?.parse().map_err(|_| BigDecimalError::OutOfRange)
            }
        }
    )*};
}

integers!(i32 u32 i64 u64 i128 u128);

impl From<BigInt> for BigDecimal {
    fn from(value: BigInt) -> Self {
        Self(value.0)
    }
}

/// If there is no fraction, or only zeros in it.
impl TryFrom<&BigDecimal> for BigInt {
    type Error = BigDecimalError;

    fn try_from(value: &BigDecimal) -> Result<Self, Self::Error> {
        Ok(Self(match value.integer()? {
            // That of a fraction which is zero.
            "-0" => "0".into(),
            text => text.into(),
        }))
    }
}

impl NativeScalar for BigInt {
    const NAME: &'static str = "BigInt";
    const QUALIFIED_NAME: &'static str = "BigInt!";
    const DESCRIPTION: &'static str = "An integer of any size, as text such as \
                                       `\"12345678901234567890\"`. An integer that fits in 64 \
                                       bits is also accepted as a number.";
    const SPECIFIED_BY_URL: Option<&'static str> = None;
    const EXPECTED: &'static str = "text of an integer such as \"-12345678901234567890\"";
}

impl NativeScalar for BigDecimal {
    const NAME: &'static str = "BigDecimal";
    const QUALIFIED_NAME: &'static str = "BigDecimal!";
    const DESCRIPTION: &'static str = "A decimal number of any size and precision, as text such \
                                       as `\"1.50\"`. An integer that fits in 64 bits is also \
                                       accepted as a number. One with a point or an exponent has \
                                       to be text.";
    const SPECIFIED_BY_URL: Option<&'static str> = None;
    const EXPECTED: &'static str = "text of a decimal number such as \"-1.50\"";

    /// A few digits with an exponent stand for thousands. One that has too many of them
    /// is refused before they are written out, so it does not count.
    #[cfg(feature = "resolvers")]
    fn count_more(value: &mut Supplied<'_>) -> Option<Box<InputErrorParts>> {
        let Value::String(text) = value.get() else {
            return None;
        };
        if !text.contains(['e', 'E']) {
            return None;
        }
        let number = Decimal::parse(text).ok()?;
        let size = number.size(InputRules::current().digits)?;
        let more = weight_of_text(size).saturating_sub(text_weight(text));
        value.spend(more).err()
    }
}

/// Reads text, or a number that is exact. `inexact` is said of another one.
fn parse_number<N, E: Display>(
    value: &Value,
    parse: impl FnOnce(&str, u32) -> Result<N, E>,
    inexact: E,
) -> InputValueResult<N>
where
    N: NativeScalar + From<i64> + From<u64>,
{
    let exact = |number: &Number| {
        let signed = number.as_i64().map(N::from);
        signed.or_else(|| number.as_u64().map(N::from))
    };
    match value {
        Value::Number(number) => exact(number).ok_or_else(|| unreadable::<N, N>(&inexact, value)),
        _ => parse_text::<N, _, _>(value, |text| parse(text, InputRules::current().digits)),
    }
}

macro_rules! big_number {
    ($ty:ident, $err:ident $(, $($check:tt)+)?) => {
        impl Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let (negative, digits) = split_sign(&self.0);
                f.pad_integral(!negative, "", digits)
            }
        }

        impl From<$ty> for String {
            fn from(value: $ty) -> Self {
                value.0.into()
            }
        }

        impl ScalarType for $ty {
            const LOOKS: bool = true;

            fn parse(value: Value) -> InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &Value) -> InputValueResult<Self> {
                parse_number(value, Self::parse_with_limit, $err::Inexact)
            }

            $($($check)+)?

            fn to_value(&self) -> Value {
                Value::String(self.0.to_string())
            }

            fn write_json(&self, out: &mut JsonWriter) {
                out.string(&self.0);
            }

            fn scalar_view(&self) -> View<'_> {
                View::string(&self.0)
            }

            fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
                Returned::value(self.into())
            }
        }

        native_scalar!($ty as $ty);
        native_text!($ty, $err);
    };
}

big_number!(BigInt, BigIntError);
big_number!(
    BigDecimal,
    BigDecimalError,
    /// A few digits with an exponent stand for thousands, which are only counted here.
    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        let Value::String(text) = value else {
            return Self::parse_ref(value).map(drop);
        };
        let size = Decimal::parse(text).and_then(|number| {
            let size = number.size(InputRules::current().digits);
            size.ok_or(BigDecimalError::TooManyDigits)
        });
        size.map(drop)
            .map_err(|err| unreadable::<Self, Self>(&err, value))
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    /// The check writes no digits, and refuses the same as what does.
    #[test]
    fn a_check_says_what_a_read_does() {
        for (text, is_one) in [
            ("1.50", true),
            ("1e4095", true),
            ("1e4096", false),
            ("1e-4095", true),
            ("1e-4096", false),
            ("0e999999999999", true),
            ("1e999999999999999999999999", false),
            ("01", false),
            ("1e", false),
            ("", false),
        ] {
            let value = Value::from(text);
            let read = BigDecimal::parse_ref(&value).map(drop);
            let checked = BigDecimal::check(&value);
            assert_eq!(checked.is_ok(), read.is_ok(), "{text}");
            assert_eq!(checked.is_ok(), is_one, "{text}");
            if let (Err(checked), Err(read)) = (checked, read) {
                assert_eq!(
                    checked.into_server_error(Default::default()),
                    read.into_server_error(Default::default())
                );
            }
        }
        assert!(BigDecimal::check(&Value::from(7)).is_ok());
        assert!(BigDecimal::check(&Value::from(true)).is_err());
    }
}
