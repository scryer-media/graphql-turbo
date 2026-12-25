use std::{cmp::Ordering, fmt::Display, num::NonZero};

use super::{Digits, Message, refuse};
use crate::{ErrorCode, InputType, InputValueError, Value, error::InputErrorParts};

/// A number as the validators compare it. No number that [`Number`] is
/// implemented for loses anything in it.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Num<'a> {
    /// An integer.
    Int(i128),
    /// A number that may have a fraction.
    Float(f64),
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

numbers!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

impl Number for crate::Long {
    fn number(&self) -> Num<'_> {
        self.0.number()
    }
}

impl Number for f32 {
    fn number(&self) -> Num<'_> {
        Num::Float(f64::from(*self))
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
    /// How it compares with `other`. Nothing is rounded for it. `None` if one of
    /// them is not a number.
    fn compare(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(&b),
            (Self::Int(a), Self::Float(b)) => compare_int(a, b),
            (Self::Float(a), Self::Int(b)) => compare_int(b, a).map(Ordering::reverse),
            (a, b) => with_digits(a, b, |a, b| a.cmp(&b)),
        }
    }

    fn is_multiple_of(self, of: Self) -> bool {
        match (self, of) {
            (Self::Int(value), Self::Int(of)) => value.checked_rem(of) == Some(0),
            (Self::Int(value), Self::Float(of)) => value as f64 % of == 0.0,
            (Self::Float(value), Self::Int(of)) => value % of as f64 == 0.0,
            (Self::Float(value), Self::Float(of)) => value % of == 0.0,
            (value, of) => {
                with_digits(value, of, |value, of| value.is_multiple_of(&of)) == Some(true)
            }
        }
    }

    /// Its text without an exponent, if it is no digits yet. A number with a
    /// fraction is the shortest decimal number that is read as the same one.
    fn text(self) -> String {
        match self {
            Self::Int(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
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

    fn value(self) -> Value {
        match self {
            Self::Int(value) => i64::try_from(value)
                .map(Value::from)
                .or_else(|_| u64::try_from(value).map(Value::from))
                .unwrap_or_else(|_| float(value as f64)),
            Self::Float(value) => float(value),
            Self::Digits(digits) => digits.to_string().into(),
        }
    }
}

fn with_digits<T>(
    a: Num<'_>,
    b: Num<'_>,
    f: impl FnOnce(Digits<'_>, Digits<'_>) -> T,
) -> Option<T> {
    let texts = (a.text(), b.text());
    Some(f(a.digits(&texts.0)?, b.digits(&texts.1)?))
}

/// `null` for what is not finite, which JSON has no number for.
fn float(value: f64) -> Value {
    crate::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn compare_int(a: i128, b: f64) -> Option<Ordering> {
    // 2^127, the first number that `i128` does not have.
    const END: f64 = -(i128::MIN as f64);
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

/// Which side of its limit a number has to be on.
#[derive(Clone, Copy)]
enum Side {
    AtMost,
    AtLeast,
}

fn check_side(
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

fn check_multiple(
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
/// With a fraction in one of them it is the remainder of the two binary numbers
/// that has to be 0, and 0.3 is no multiple of 0.1 then. For a
/// [`BigInt`](crate::BigInt) or a [`BigDecimal`](crate::BigDecimal) the numbers are
/// decimal, and it is one.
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
    fn what_is_no_number_is_refused() {
        assert!(maximum(&f64::NAN, 5_i64).is_err());
        assert!(minimum(&f64::NAN, 5_i64).is_err());
        assert!(minimum(&f64::NAN, 5.0_f64).is_err());
        assert!(multiple_of(&f64::NAN, 5_i64).is_err());
        assert!(maximum(&f64::INFINITY, 5_i64).is_err());
        assert!(minimum(&f64::NEG_INFINITY, 5_i64).is_err());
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
