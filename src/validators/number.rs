// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{cmp::Ordering, fmt::Display, num::NonZero};

use super::{Digits, Message, refuse};
use crate::{ErrorCode, InputType, InputValueError, Value, error::InputErrorParts};

/// A number as the validators compare it. No number that [`Number`] is
/// implemented for loses anything in it. An implementation for a type of your own
/// that has a value as an `f32` gives a `Single`.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Num<'a> {
    /// An integer.
    Int(i128),
    /// An integer that may be larger than `Int` has room for.
    Large(u128),
    /// A number that may have a fraction.
    Float(f64),
    /// One with the digits of an `f32`. What it is compared with is rounded to
    /// one too: the `f32` that is made of 0.1 is above the `f64` 0.1.
    Single(f32),
    /// A number of any size, which is decimal.
    Digits(Digits<'a>),
}

/// A type that `minimum`, `maximum` and `multiple_of` can check.
///
/// Implement it for a scalar of your own to use them on it.
#[diagnostic::on_unimplemented(
    message = "the validators `minimum`, `maximum` and `multiple_of` check numbers, and `{Self}` is not one",
    label = "not a number",
    note = "implement `graphql_turbo::validators::Number` for it, or use `validator(custom = ...)`"
)]
pub trait Number: Display {
    /// The value.
    fn number(&self) -> Num<'_>;
}

macro_rules! numbers {
    ($($ty:ident)*) => {
        $(
            impl Number for $ty {
                fn number(&self) -> Num<'_> {
                    // `isize` and `usize` have no `From`, and at most 64 bits.
                    Num::Int(*self as i128)
                }
            }

            impl Number for NonZero<$ty> {
                fn number(&self) -> Num<'_> {
                    Num::Int(self.get() as i128)
                }
            }
        )*
    };
}

numbers!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 usize);

impl Number for u128 {
    fn number(&self) -> Num<'_> {
        Num::Large(*self)
    }
}

impl Number for NonZero<u128> {
    fn number(&self) -> Num<'_> {
        Num::Large(self.get())
    }
}

impl Number for crate::Long {
    fn number(&self) -> Num<'_> {
        self.0.number()
    }
}

impl Number for f32 {
    fn number(&self) -> Num<'_> {
        Num::Single(*self)
    }
}

impl Number for f64 {
    fn number(&self) -> Num<'_> {
        Num::Float(*self)
    }
}

#[cfg(feature = "big-numbers")]
impl Number for crate::BigInt {
    fn number(&self) -> Num<'_> {
        Num::Digits(self.digits())
    }
}

#[cfg(feature = "big-numbers")]
impl Number for crate::BigDecimal {
    fn number(&self) -> Num<'_> {
        Num::Digits(self.digits())
    }
}

impl Num<'_> {
    /// `Large` only if `Int` has no room for it.
    fn reduced(self) -> Self {
        match self {
            Self::Large(value) => i128::try_from(value).map_or(self, Self::Int),
            _ => self,
        }
    }

    /// How it compares with `limit`. `None` if one of them is not a number.
    fn compare(self, limit: Self) -> Option<Ordering> {
        match (self.reduced(), limit.reduced()) {
            (a @ Self::Digits(_), b) | (a, b @ Self::Digits(_)) => {
                with_digits(a, b, |a, b| a.cmp(&b))
            }
            (Self::Single(a), b) => match b.single() {
                Some(b) => a.partial_cmp(&b),
                None => Self::Float(a.into()).compare(b),
            },
            (a, Self::Single(b)) => a.compare(Self::Float(b.into())),
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::Large(a), Self::Large(b)) => Some(a.cmp(&b)),
            (Self::Int(_), Self::Large(_)) => Some(Ordering::Less),
            (Self::Large(_), Self::Int(_)) => Some(Ordering::Greater),
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(&b),
            (Self::Int(a), Self::Float(b)) => compare_int(a, b),
            (Self::Float(a), Self::Int(b)) => compare_int(b, a).map(Ordering::reverse),
            (Self::Large(a), Self::Float(b)) => compare_large(a, b),
            (Self::Float(a), Self::Large(b)) => compare_large(b, a).map(Ordering::reverse),
        }
    }

    fn is_multiple_of(self, of: Self) -> bool {
        if matches!(self, Self::Digits(_)) || matches!(of, Self::Digits(_)) {
            return with_digits(self, of, |value, of| value.is_multiple_of(&of)) == Some(true);
        }
        if let Self::Single(value) = self
            && let Some(of) = of.single()
        {
            return value % of == 0.0;
        }
        match (self.size(), of.size()) {
            (Size::Whole(value), Size::Whole(of)) => value.checked_rem(of) == Some(0),
            // The fraction is an odd number over a power of 2, and the power
            // makes no difference.
            (Size::Whole(value), Size::Float(of)) if of.is_finite() && of.fract() != 0.0 => {
                value % odd_part(of) == 0
            }
            // It is larger than all but 0 can be a multiple of.
            (Size::Whole(value), Size::Float(of)) => value == 0 && !of.is_nan(),
            (Size::Float(value), Size::Whole(of)) => {
                value.fract() == 0.0 && is_large_multiple(value, of)
            }
            (Size::Float(value), Size::Float(of)) => value % of == 0.0,
        }
    }

    /// It without its sign, which makes no difference to `is_multiple_of`.
    fn size(self) -> Size {
        match self {
            Self::Int(value) => Size::Whole(value.unsigned_abs()),
            Self::Large(value) => Size::Whole(value),
            _ => match self.float().abs() {
                float if float.fract() == 0.0 && float < 2.0 * END => Size::Whole(float as u128),
                float => Size::Float(float),
            },
        }
    }

    /// The nearest `f32`, if there is one that is neither 0 nor infinite.
    fn single(self) -> Option<f32> {
        Some(self.float() as f32).filter(|single| single.is_normal())
    }

    /// The nearest `f64`.
    fn float(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Large(value) => value as f64,
            Self::Float(value) => value,
            Self::Single(value) => value.into(),
            Self::Digits(digits) => digits.to_string().parse().unwrap_or(f64::NAN),
        }
    }

    /// Its text without an exponent, if it is no digits yet. A number with a
    /// fraction is the shortest decimal number that is read as the same one.
    fn text(self) -> String {
        match self {
            Self::Int(value) => value.to_string(),
            Self::Large(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
            Self::Single(value) => value.to_string(),
            Self::Digits(_) => String::new(),
        }
    }

    /// `None` if it is not a number. `text` is its [`text`](Self::text).
    fn digits<'a>(self, text: &'a str) -> Option<Digits<'a>>
    where
        Self: 'a,
    {
        match self {
            Self::Digits(digits) => Some(digits),
            _ => Digits::parse(text),
        }
    }

    /// An integer that JSON readers have no number for is a text.
    fn value(self) -> Value {
        match self.reduced() {
            Self::Int(value) => i64::try_from(value)
                .map(Value::from)
                .or_else(|_| u64::try_from(value).map(Value::from))
                .unwrap_or_else(|_| value.to_string().into()),
            Self::Large(value) => value.to_string().into(),
            Self::Float(value) => float(value),
            Self::Single(value) => float(value.into()),
            Self::Digits(digits) => digits.to_string().into(),
        }
    }
}

/// A number without its sign, for [`Num::is_multiple_of`].
enum Size {
    Whole(u128),
    /// With a fraction, or 2^128 and above, or not finite.
    Float(f64),
}

fn with_digits<T>(
    a: Num<'_>,
    b: Num<'_>,
    f: impl FnOnce(Digits<'_>, Digits<'_>) -> T,
) -> Option<T> {
    let texts = (a.text(), b.text());
    Some(f(a.digits(&texts.0)?, b.digits(&texts.1)?))
}

/// 2^127, the first number that `i128` does not have.
const END: f64 = -(i128::MIN as f64);

/// The digits of a float that is not 0, without the zeros at their end.
fn odd_part(value: f64) -> u128 {
    const DIGITS: u32 = f64::MANTISSA_DIGITS - 1;
    let bits = value.abs().to_bits();
    let digits = bits & ((1 << DIGITS) - 1);
    // All but the smallest numbers have a 1 before their digits.
    let digits = digits | u64::from(value.is_normal()) << DIGITS;
    u128::from(digits >> digits.trailing_zeros())
}

/// Whether a whole float that `u128` has no room for is a multiple of `of`.
fn is_large_multiple(value: f64, of: u128) -> bool {
    if of == 0 {
        return false;
    }
    let odd = odd_part(value);
    let mut whole = value;
    let mut rest = odd % of;
    // `value` is `odd` doubled until it is as large.
    while whole > odd as f64 {
        whole /= 2.0;
        rest = match of - rest {
            to_go if rest >= to_go => rest - to_go,
            _ => rest * 2,
        };
    }
    rest == 0
}

/// `null` for what is not finite, which JSON has no number for.
fn float(value: f64) -> Value {
    crate::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn compare_int(a: i128, b: f64) -> Option<Ordering> {
    if b.is_nan() {
        None
    } else if b >= END {
        Some(Ordering::Less)
    } else if b < -END {
        Some(Ordering::Greater)
    } else {
        // Without its fraction it is an integer that `i128` has.
        let whole = b.trunc();
        let fraction = 0.0_f64.partial_cmp(&(b - whole))?;
        Some(a.cmp(&(whole as i128)).then(fraction))
    }
}

/// `a` has no room in `i128`.
fn compare_large(a: u128, b: f64) -> Option<Ordering> {
    // A float from 2^127 to 2^128 is an integer that `u128` has.
    if b.is_nan() {
        None
    } else if b >= 2.0 * END {
        Some(Ordering::Less)
    } else if b < END {
        Some(Ordering::Greater)
    } else {
        Some(a.cmp(&(b as u128)))
    }
}

/// Which side of its limit a number has to be on.
#[derive(Clone, Copy)]
pub(super) enum Side {
    AtMost,
    AtLeast,
}

pub(super) fn check_side(
    value: &dyn Number,
    side: Side,
    limit: &dyn Number,
    type_name: super::TypeName,
) -> Result<(), Box<InputErrorParts>> {
    let (number, bound) = (value.number(), limit.number());
    let (wrong, code, words) = match side {
        Side::AtMost => (Ordering::Greater, ErrorCode::ValueTooLarge, "less"),
        Side::AtLeast => (Ordering::Less, ErrorCode::ValueTooSmall, "greater"),
    };
    match number.compare(bound) {
        Some(order) if order != wrong => Ok(()),
        _ => Err(refuse(
            type_name,
            code,
            Message::Value(
                &"the value is ",
                &crate::echo(&value),
                &format_args!(", must be {words} than or equal to {limit}"),
            ),
            [("limit", bound.value()), ("actual", number.value())],
        )),
    }
}

pub(super) fn check_multiple(
    value: &dyn Number,
    of: &dyn Number,
    type_name: super::TypeName,
) -> Result<(), Box<InputErrorParts>> {
    let (number, limit) = (value.number(), of.number());
    if number.is_multiple_of(limit) {
        return Ok(());
    }
    Err(refuse(
        type_name,
        ErrorCode::ValueNotMultiple,
        Message::Value(
            &"the value is ",
            &crate::echo(&value),
            &format_args!(", must be a multiple of {of}"),
        ),
        [("limit", limit.value()), ("actual", number.value())],
    ))
}

/// Checks that a number is not greater than `n`.
///
/// # Errors
///
/// [`ErrorCode::ValueTooLarge`] if it is, or is not a number.
pub fn maximum<T: Number + InputType>(value: &T, n: impl Number) -> Result<(), InputValueError<T>> {
    check_side(value, Side::AtMost, &n, T::type_name).map_err(InputValueError::from_parts)
}

/// Checks that a number is not less than `n`.
///
/// # Errors
///
/// [`ErrorCode::ValueTooSmall`] if it is, or is not a number.
pub fn minimum<T: Number + InputType>(value: &T, n: impl Number) -> Result<(), InputValueError<T>> {
    check_side(value, Side::AtLeast, &n, T::type_name).map_err(InputValueError::from_parts)
}

/// Checks that a number is a multiple of `n`, as 0 is.
///
/// Nothing is rounded for it. The numbers are those that a float has, which are
/// binary: 0.3 is no multiple of 0.1. For a [`BigInt`](crate::BigInt) or a
/// [`BigDecimal`](crate::BigDecimal) they are decimal, and it is one.
///
/// # Errors
///
/// [`ErrorCode::ValueNotMultiple`] if it is not. Nothing is a multiple of 0.
pub fn multiple_of<T: Number + InputType>(
    value: &T,
    n: impl Number,
) -> Result<(), InputValueError<T>> {
    check_multiple(value, &n, T::type_name).map_err(InputValueError::from_parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        assert!(maximum(&5, 5_i64).is_ok());
        assert!(maximum(&6, 5_i64).is_err());
        assert!(minimum(&5, 5_i64).is_ok());
        assert!(minimum(&4, 5_i64).is_err());
        assert!(minimum(&-4, -5_i64).is_ok());
        assert!(multiple_of(&15, 5_i64).is_ok());
        assert!(multiple_of(&-15, 5_i64).is_ok());
        assert!(multiple_of(&14, 5_i64).is_err());
        assert!(multiple_of(&0, 5_i64).is_ok());
        assert!(multiple_of(&0.0_f64, 1.5_f64).is_ok());
    }

    #[test]
    fn a_fraction_is_not_cut_off() {
        assert!(maximum(&1.9_f64, 1_i64).is_err());
        assert!(maximum(&1.0_f64, 1_i64).is_ok());
        assert!(minimum(&-1.9_f64, -1_i64).is_err());
        assert!(minimum(&2, 1.5_f64).is_ok());
        assert!(minimum(&1, 1.5_f64).is_err());
        assert!(maximum(&-1, -1.5_f64).is_err());
        assert!(maximum(&-2, -1.5_f64).is_ok());
        assert!(multiple_of(&4.5_f64, 2_i64).is_err());
        assert!(multiple_of(&4.0_f64, 2_i64).is_ok());
        assert!(multiple_of(&4.5_f64, 1.5_f64).is_ok());
    }

    #[test]
    fn large_numbers_keep_their_sign_and_digits() {
        assert!(maximum(&u64::MAX, 10_i64).is_err());
        assert!(minimum(&u64::MAX, 10_i64).is_ok());
        assert!(maximum(&1e300_f64, i64::MAX).is_err());
        assert!(minimum(&-1e300_f64, i64::MIN).is_err());
        assert!(maximum(&i64::MAX, 1e300_f64).is_ok());
        // 2^53 + 1, which `f64` does not have.
        assert!(maximum(&9_007_199_254_740_993_i64, 9_007_199_254_740_992.0_f64).is_err());
    }

    #[test]
    fn integers_of_128_bits() {
        const END: u128 = i128::MAX.unsigned_abs() + 1;
        let compare = |a: &dyn Number, b: &dyn Number| {
            let order = a.number().compare(b.number());
            assert_eq!(b.number().compare(a.number()), order.map(Ordering::reverse));
            order.expect("both are numbers")
        };
        assert_eq!(compare(&5_u128, &5_i64), Ordering::Equal);
        assert_eq!(compare(&u128::MAX, &i128::MAX), Ordering::Greater);
        assert_eq!(compare(&u128::MAX, &(u128::MAX - 1)), Ordering::Greater);
        assert_eq!(compare(&i128::MIN, &u128::MAX), Ordering::Less);
        assert_eq!(compare(&END, &(END as f64)), Ordering::Equal);
        assert_eq!(compare(&(END + 1), &(END as f64)), Ordering::Greater);
        assert_eq!(compare(&u128::MAX, &2.0_f64.powi(128)), Ordering::Less);
        assert_eq!(compare(&END, &1e10_f64), Ordering::Greater);
        assert!(u128::MAX.number().compare(f64::NAN.number()).is_none());

        let is_multiple = |a: &dyn Number, of: &dyn Number| a.number().is_multiple_of(of.number());
        assert!(is_multiple(&u128::MAX, &5));
        assert!(is_multiple(&u128::MAX, &-5));
        assert!(!is_multiple(&u128::MAX, &7));
        assert!(is_multiple(&i128::MIN, &-1));
        assert!(is_multiple(&i128::MIN, &END));
        assert!(!is_multiple(&u128::MAX, &0));
        // As an `f64` it is 2^128.
        assert!(!is_multiple(&u128::MAX, &2.0_f64.powi(128)));
        assert!(is_multiple(&u128::MAX, &1.5));
        // Floats that `u128` has no room for.
        assert!(!is_multiple(&2.0_f64.powi(130), &7));
        assert!(is_multiple(&(7.0 * 2.0_f64.powi(130)), &7));
        assert!(is_multiple(&(3.0 * 2.0_f64.powi(130)), &(3_u128 << 126)));
        assert!(!is_multiple(&2.0_f64.powi(130), &u128::MAX));
        assert!(!is_multiple(&2.0_f64.powi(130), &0));
    }

    #[cfg(feature = "big-numbers")]
    #[test]
    fn limits_of_128_bits_for_a_big_number() {
        let number = crate::BigInt::from(u128::MAX);
        assert!(maximum(&number, u128::MAX).is_ok());
        assert!(maximum(&number, u128::MAX - 1).is_err());
        assert!(minimum(&number, i128::MAX).is_ok());
        assert!(multiple_of(&number, 5_u128).is_ok());
        let number = crate::BigInt::from(i128::MIN);
        assert!(minimum(&number, i128::MIN).is_ok());
        assert!(minimum(&number, i128::MIN + 1).is_err());
        let tenth: crate::BigDecimal = "0.1".parse().expect("it is one");
        assert!(maximum(&tenth, 0.1_f32).is_ok());
        assert!(minimum(&tenth, 0.1_f32).is_ok());
        assert!(multiple_of(&0.3_f32, tenth).is_ok());
    }

    #[test]
    fn what_is_no_number_is_refused() {
        assert!(maximum(&f64::NAN, 5_i64).is_err());
        assert!(minimum(&f64::NAN, 5_i64).is_err());
        assert!(minimum(&f64::NAN, 5.0_f64).is_err());
        assert!(multiple_of(&f64::NAN, 5_i64).is_err());
        assert!(maximum(&f64::INFINITY, 5_i64).is_err());
        assert!(minimum(&f64::NEG_INFINITY, 5_i64).is_err());
    }

    #[test]
    fn multiples_are_exact() {
        const ODD: i64 = (1 << 53) + 1;
        // `f64` has the number below and the one above.
        assert!(multiple_of(&ODD, 2.0_f64).is_err());
        assert!(multiple_of(&(ODD - 1), 2.0_f64).is_ok());
        assert!(multiple_of(&ODD, 1.5_f64).is_ok());
        assert!(multiple_of(&(ODD + 1), 1.5_f64).is_err());
        assert!(multiple_of(&ODD, 0.25_f64).is_ok());
        assert!(multiple_of(&i64::MIN, -0.5_f64).is_ok());
        assert!(multiple_of(&u64::MAX, 1.5_f64).is_ok());
        assert!(multiple_of(&u64::MAX, 2.5_f64).is_ok());
        assert!(multiple_of(&u64::MAX, 3.5_f64).is_err());
        assert!(multiple_of(&9_007_199_254_740_992.0_f64, ODD).is_err());
        assert!(multiple_of(&0.5_f64, ODD).is_err());
        assert!(multiple_of(&1e300_f64, 1e150_f64).is_err());
        assert!(multiple_of(&1e300_f64, 2_i64).is_ok());
        assert!(multiple_of(&5, f64::INFINITY).is_err());
        assert!(multiple_of(&f64::INFINITY, 5_i64).is_err());
        assert!(multiple_of(&5, f64::NAN).is_err());
        assert!(multiple_of(&3, f64::MIN_POSITIVE).is_ok());
        assert!(multiple_of(&i64::MIN, -1_i64).is_ok());
    }

    #[test]
    fn a_single_is_compared_as_one() {
        assert!(maximum(&0.1_f32, 0.1_f64).is_ok());
        assert!(minimum(&0.7_f32, 0.7_f64).is_ok());
        assert!(maximum(&0.11_f32, 0.1_f64).is_err());
        assert!(multiple_of(&0.1_f32, 0.1_f64).is_ok());
        assert!(maximum(&1e30_f32, 1e30_f64).is_ok());
        assert!(maximum(&f32::MAX, 1e300_f64).is_ok());
        assert!(maximum(&f32::INFINITY, 1e300_f64).is_err());
        assert!(minimum(&f32::NEG_INFINITY, -1e300_f64).is_err());
        assert!(maximum(&f32::NAN, 1.0_f64).is_err());
        assert!(maximum(&16_777_218.0_f32, 16_777_217_i64).is_err());
        assert!(minimum(&5.0_f32, 5_i64).is_ok());
        assert!(minimum(&4.9_f32, 5_i64).is_err());
        assert!(maximum(&5, 5.0_f32).is_ok());
    }

    #[test]
    fn nothing_is_a_multiple_of_zero() {
        assert!(multiple_of(&5, 0_i64).is_err());
        assert!(multiple_of(&0, 0_i64).is_err());
        assert!(multiple_of(&5.0_f64, 0.0_f64).is_err());
        assert!(multiple_of(&5, 0.0_f64).is_err());
    }

    #[test]
    fn numbers_that_are_not_zero() {
        let five = NonZero::new(5_i32).expect("5 is not 0");
        assert!(maximum(&five, 5_i64).is_ok());
        assert!(maximum(&five, 4_i64).is_err());
    }
}
