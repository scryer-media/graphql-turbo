use std::{
    cmp::Ordering,
    fmt::{self, Display},
};

/// A number that `minimum`, `maximum` and `multiple_of` can check.
///
/// It is compared as it is, without a conversion that could change it.
pub trait Number: Display {
    /// How this number compares to `limit`. There is no answer for a number or a
    /// limit that is not a number.
    fn compare(&self, limit: Limit) -> Option<Ordering>;

    /// Whether this number is `step` times an integer other than zero.
    fn multiple_of(&self, step: Limit) -> bool;
}

/// What a number is checked against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    /// An integer.
    Int(i64),
    /// A number with a fraction.
    Float(f64),
}

impl Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => n.fmt(f),
            Self::Float(n) => n.fmt(f),
        }
    }
}

macro_rules! limits {
    ($($variant:ident: $($ty:ty)*;)*) => {
        $($(impl From<$ty> for Limit {
            fn from(n: $ty) -> Self {
                Self::$variant(n.into())
            }
        })*)*
    };
}

limits! {
    Int: i8 i16 i32 i64 u8 u16 u32;
    Float: f32 f64;
}

fn compare_int(n: i128, limit: Limit) -> Option<Ordering> {
    match limit {
        Limit::Int(limit) => Some(n.cmp(&limit.into())),
        Limit::Float(limit) => compare_float(limit, n).map(Ordering::reverse),
    }
}

/// `n` as a float could be another number, so this compares the integer part of
/// the float, and then what is left of it.
fn compare_float(float: f64, n: i128) -> Option<Ordering> {
    // The conversion gives the nearest `i128` for a float that is out of range,
    // and there are floats that are exactly the least one.
    let whole = float.trunc() as i128;
    match whole.cmp(&n) {
        _ if float.is_nan() => None,
        // The greatest `i128` is not a float.
        Ordering::Equal if whole == i128::MAX => Some(Ordering::Greater),
        Ordering::Equal if float < i128::MIN as f64 => Some(Ordering::Less),
        Ordering::Equal => float.fract().partial_cmp(&0.0),
        other => Some(other),
    }
}

macro_rules! integers {
    ($($ty:ty)*) => {
        $(impl Number for $ty {
            fn compare(&self, limit: Limit) -> Option<Ordering> {
                match i128::try_from(*self) {
                    Ok(n) => compare_int(n, limit),
                    // Only a `u128` does not fit.
                    Err(_) => match limit {
                        Limit::Float(limit) => (*self as f64).partial_cmp(&limit),
                        Limit::Int(_) => Some(Ordering::Greater),
                    },
                }
            }

            fn multiple_of(&self, step: Limit) -> bool {
                match (step, i128::try_from(*self)) {
                    (Limit::Int(step), Ok(n)) => {
                        n != 0 && n.checked_rem(i128::from(step).abs()) == Some(0)
                    }
                    _ => (*self as f64).multiple_of(step),
                }
            }
        })*
    };
}

integers!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize);

impl Number for f64 {
    fn compare(&self, limit: Limit) -> Option<Ordering> {
        match limit {
            Limit::Int(limit) => compare_float(*self, limit.into()),
            Limit::Float(limit) => self.partial_cmp(&limit),
        }
    }

    fn multiple_of(&self, step: Limit) -> bool {
        let step = match step {
            Limit::Int(step) => step as f64,
            Limit::Float(step) => step,
        };
        // The rest is not a number if the step is zero.
        *self != 0.0 && *self % step == 0.0
    }
}

impl Number for f32 {
    fn compare(&self, limit: Limit) -> Option<Ordering> {
        f64::from(*self).compare(limit)
    }

    fn multiple_of(&self, step: Limit) -> bool {
        f64::from(*self).multiple_of(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_without_loss() {
        use Ordering::{Equal, Greater, Less};

        let int = Limit::Int;
        let float = Limit::Float;
        for (order, expected) in [
            (u64::MAX.compare(int(10)), Greater),
            (u128::MAX.compare(int(10)), Greater),
            (u128::MAX.compare(float(1e10)), Greater),
            (i128::MIN.compare(int(i64::MIN)), Less),
            (10.9.compare(int(10)), Greater),
            ((-10.9).compare(int(-10)), Less),
            (10.0.compare(int(10)), Equal),
            (0.5f32.compare(int(0)), Greater),
            (10i32.compare(float(10.5)), Less),
            ((-10i32).compare(float(-10.5)), Greater),
            (11u8.compare(float(10.5)), Greater),
            // The next number up is not a float.
            (
                9_007_199_254_740_993i64.compare(float(9_007_199_254_740_992.0)),
                Greater,
            ),
            (i64::MAX.compare(float(i64::MAX as f64)), Less),
            (i128::MAX.compare(float(2f64.powi(127))), Less),
            (i128::MIN.compare(float(-(2f64.powi(127)))), Equal),
            (i128::MAX.compare(float(f64::INFINITY)), Less),
            (i128::MIN.compare(float(f64::NEG_INFINITY)), Greater),
            (f64::INFINITY.compare(int(i64::MAX)), Greater),
            (f64::NEG_INFINITY.compare(int(i64::MIN)), Less),
            (i128::MIN.compare(float(-(2f64.powi(128)))), Greater),
        ] {
            assert_eq!(order, Some(expected));
        }
        assert_eq!(f64::NAN.compare(int(0)), None);
        assert_eq!(0.0.compare(float(f64::NAN)), None);
        assert_eq!(0i32.compare(float(f64::NAN)), None);
    }

    #[test]
    fn multiples() {
        let int = Limit::Int;
        let float = Limit::Float;
        assert!(6i32.multiple_of(int(3)));
        assert!(6i32.multiple_of(int(-3)));
        assert!(6i32.multiple_of(float(1.5)));
        assert!(4.5.multiple_of(float(1.5)));
        assert!((u64::MAX - 5).multiple_of(int(10)));
        for none in [
            0i32.multiple_of(int(3)),
            5i32.multiple_of(int(3)),
            10.5.multiple_of(int(5)),
            // This has no multiples, and is no reason to panic.
            5i32.multiple_of(int(0)),
            5.0.multiple_of(int(0)),
            f64::NAN.multiple_of(int(1)),
            f64::INFINITY.multiple_of(int(1)),
        ] {
            assert!(!none);
        }
        assert!(i128::MIN.multiple_of(int(-1)));
    }
}
