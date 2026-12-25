use std::{cmp::Ordering, fmt::Display, num::NonZero};

use super::refuse;
use crate::{ErrorCode, InputType, InputValueError, Value, error::InputErrorParts};

/// A number as the validators compare it. No integer or float that
/// [`Number`] is implemented for loses anything in it. An implementation for a
/// type of your own that has a value as an `f32` gives a `Single`.
#[derive(Debug, Clone, Copy)]
pub enum Num {
    /// An integer.
    Int(i128),
    /// A number that may have a fraction.
    Float(f64),
    /// One with the digits of an `f32`. What it is compared with is rounded to
    /// one too: the `f32` that is made of 0.1 is above the `f64` 0.1.
    Single(f32),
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
    fn number(&self) -> Num;
}

macro_rules! numbers {
    ($($ty:ident)*) => {
        $(
            impl Number for $ty {
                fn number(&self) -> Num {
                    // `isize` and `usize` have no `From`, and at most 64 bits.
                    Num::Int(*self as i128)
                }
            }

            impl Number for NonZero<$ty> {
                fn number(&self) -> Num {
                    self.get().number()
                }
            }
        )*
    };
}

numbers!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

impl Number for crate::Long {
    fn number(&self) -> Num {
        self.0.number()
    }
}

impl Number for f32 {
    fn number(&self) -> Num {
        Num::Single(*self)
    }
}

impl Number for f64 {
    fn number(&self) -> Num {
        Num::Float(*self)
    }
}

impl Num {
    /// How it compares with `limit`. `None` if one of them is not a number.
    fn compare(self, limit: Self) -> Option<Ordering> {
        match (self, limit) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::Single(a), b) => match b.single() {
                Some(b) => a.partial_cmp(&b),
                None => Self::Float(a.into()).compare(b),
            },
            (a, Self::Single(b)) => a.compare(Self::Float(b.into())),
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(&b),
            (Self::Int(a), Self::Float(b)) => compare_int(a, b),
            (Self::Float(a), Self::Int(b)) => compare_int(b, a).map(Ordering::reverse),
        }
    }

    /// The nearest `f32`, if there is one that is neither 0 nor infinite.
    fn single(self) -> Option<f32> {
        Some(self.float() as f32).filter(|single| single.is_normal())
    }

    fn is_zero(self) -> bool {
        match self {
            Self::Int(value) => value == 0,
            Self::Float(value) => value == 0.0,
            Self::Single(value) => value == 0.0,
        }
    }

    fn is_multiple_of(self, of: Self) -> bool {
        if let Self::Single(value) = self
            && let Some(of) = of.single()
        {
            return value % of == 0.0;
        }
        match (self.whole(), of.whole()) {
            (Self::Int(value), Self::Int(of)) => of != 0 && value.wrapping_rem(of) == 0,
            // The fraction is an odd number over a power of 2, and the power
            // makes no difference.
            (Self::Int(value), Self::Float(of)) if of.fract() != 0.0 && of.is_finite() => {
                value % odd_part(of) == 0
            }
            (value, of) => value.float() % of.float() == 0.0,
        }
    }

    /// An integer, if it is one.
    fn whole(self) -> Self {
        match self.float() {
            _ if matches!(self, Self::Int(_)) => self,
            float if float.fract() == 0.0 && float.abs() < END => Self::Int(float as i128),
            float => Self::Float(float),
        }
    }

    fn float(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
            Self::Single(value) => value.into(),
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Int(value) => i64::try_from(value)
                .map(Value::from)
                .or_else(|_| u64::try_from(value).map(Value::from))
                .unwrap_or_else(|_| float(value as f64)),
            Self::Float(value) => float(value),
            Self::Single(value) => float(value.into()),
        }
    }
}

/// 2^127, the first number that `i128` does not have.
const END: f64 = -(i128::MIN as f64);

/// The digits of a float that is not 0, without the zeros at their end.
fn odd_part(value: f64) -> i128 {
    const DIGITS: u32 = f64::MANTISSA_DIGITS - 1;
    let bits = value.abs().to_bits();
    let digits = bits & ((1 << DIGITS) - 1);
    // All but the smallest numbers have a 1 before their digits.
    let digits = digits | u64::from(value.is_normal()) << DIGITS;
    i128::from(digits >> digits.trailing_zeros())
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
            &format_args!("the value is {value}, must be {words} than or equal to {limit}"),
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
    if !number.is_zero() && number.is_multiple_of(limit) {
        return Ok(());
    }
    Err(refuse(
        type_name,
        ErrorCode::ValueNotMultiple,
        &format_args!("the value is {value}, must be a multiple of {of} and not 0"),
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

/// Checks that a number is a multiple of `n`, and not 0.
///
/// Nothing is rounded for it. The numbers are those that a float has, which are
/// binary: 0.3 is no multiple of 0.1.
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
        assert!(multiple_of(&0, 5_i64).is_err());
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
