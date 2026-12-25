// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cmp::Ordering,
    fmt::{self, Display, Formatter},
};

/// A decimal number of any size, as its digits.
///
/// # Examples
///
/// ```
/// use graphql_turbo::validators::{Digits, Num, Number};
///
/// /// The text of a sum of money, which was checked before.
/// struct Money(String);
/// # impl std::fmt::Display for Money {
/// #     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
/// #         f.write_str(&self.0)
/// #     }
/// # }
///
/// impl Number for Money {
///     fn number(&self) -> Num<'_> {
///         Digits::parse(&self.0).map_or(Num::Float(f64::NAN), Num::Digits)
///     }
/// }
///
/// assert!(Digits::parse("10.50") > Digits::parse("9.99"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digits<'a> {
    /// Whether it is less than 0.
    negative: bool,
    /// Without zeros at the start, so empty for 0.
    integer: &'a str,
    /// Without zeros at the end.
    fraction: &'a str,
}

impl<'a> Digits<'a> {
    /// Digits with maybe a `-` before them, and a point and digits after them.
    /// `None` for another text.
    #[must_use]
    pub fn parse(text: &'a str) -> Option<Self> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, text),
        };
        let (integer, fraction) = match digits.split_once('.') {
            Some((_, "")) => return None,
            Some(parts) => parts,
            None => (digits, ""),
        };
        let are_digits = |text: &str| text.bytes().all(|digit| digit.is_ascii_digit());
        (!integer.is_empty() && are_digits(integer) && are_digits(fraction))
            .then(|| Self::of(negative, integer, fraction))
    }

    /// The number of these parts, which are digits.
    pub(crate) fn of(negative: bool, integer: &'a str, fraction: &'a str) -> Self {
        let integer = integer.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        Self {
            negative: negative && !(integer.is_empty() && fraction.is_empty()),
            integer,
            fraction,
        }
    }

    fn is_zero(&self) -> bool {
        self.integer.is_empty() && self.fraction.is_empty()
    }

    /// Whether it is `of` some whole number of times. Nothing is rounded.
    pub(super) fn is_multiple_of(&self, of: &Self) -> bool {
        if of.is_zero() {
            return false;
        }
        if self.is_zero() {
            return true;
        }
        let (value, value_exponent) = self.significant();
        let (of, of_exponent) = of.significant();
        // Neither ends with a zero, so more zeros in the divisor are too many.
        let Some(zeros) = value_exponent.checked_sub(of_exponent) else {
            return false;
        };
        let Ok(zeros) = usize::try_from(zeros) else {
            return false;
        };
        let digits = value.chain(std::iter::repeat_n(0, zeros));
        match of.clone().try_fold(0_u128, |number, digit| {
            number.checked_mul(10)?.checked_add(digit.into())
        }) {
            // Room for the remainder of another digit.
            Some(of) if of <= u128::MAX / 10 => {
                digits.fold(0, |rest, digit| (rest * 10 + u128::from(digit)) % of) == 0
            }
            _ => long_remainder(digits, &of.collect::<Vec<_>>()).is_empty(),
        }
    }

    /// Its digits without the zeros at the start and the end, and which power of
    /// ten they are multiplied with.
    fn significant(&self) -> (impl Iterator<Item = u8> + Clone + use<'a>, i64) {
        let (integer, fraction) = match (self.integer, self.fraction) {
            (integer, "") => (integer.trim_end_matches('0'), ""),
            ("", fraction) => ("", fraction.trim_start_matches('0')),
            both => both,
        };
        let digits = integer.bytes().chain(fraction.bytes());
        let exponent = if self.fraction.is_empty() {
            (self.integer.len() - integer.len()) as i64
        } else {
            -(self.fraction.len() as i64)
        };
        (digits.map(|digit| digit - b'0'), exponent)
    }
}

/// What is left of a number after a division by one that `u128` has no room for,
/// without zeros at the start.
fn long_remainder(digits: impl Iterator<Item = u8>, of: &[u8]) -> Vec<u8> {
    let mut rest: Vec<u8> = Vec::with_capacity(of.len() + 1);
    for digit in digits {
        if !rest.is_empty() || digit != 0 {
            rest.push(digit);
        }
        // At most nine times.
        while (rest.len(), rest.as_slice()) >= (of.len(), of) {
            let mut borrow = false;
            let subtrahend = of.iter().rev().chain(std::iter::repeat(&0));
            for (digit, less) in rest.iter_mut().rev().zip(subtrahend) {
                let less = less + u8::from(borrow);
                borrow = *digit < less;
                *digit = if borrow { *digit + 10 } else { *digit } - less;
            }
            let zeros = rest.iter().take_while(|digit| **digit == 0).count();
            rest.drain(..zeros);
        }
    }
    rest
}

impl Ord for Digits<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let size = || {
            (self.integer.len(), self.integer, self.fraction).cmp(&(
                other.integer.len(),
                other.integer,
                other.fraction,
            ))
        };
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => size(),
            (true, true) => size().reverse(),
        }
    }
}

impl PartialOrd for Digits<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Display for Digits<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.negative {
            f.write_str("-")?;
        }
        f.write_str(match self.integer {
            "" => "0",
            integer => integer,
        })?;
        if !self.fraction.is_empty() {
            write!(f, ".{}", self.fraction)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digits(text: &str) -> Digits<'_> {
        Digits::parse(text).expect(text)
    }

    #[test]
    fn reads_and_writes() {
        for (text, expected) in [
            ("0", "0"),
            ("-0", "0"),
            ("-0.00", "0"),
            ("007.50", "7.5"),
            ("-1200", "-1200"),
        ] {
            assert_eq!(digits(text).to_string(), expected);
        }
        for text in ["", "-", ".5", "1.", "1e3", "+1", "1.2.3", "1,5"] {
            assert_eq!(Digits::parse(text), None, "{text}");
        }
    }

    #[test]
    fn are_in_order() {
        let numbers = [
            "-1000000000000000000000000",
            "-2.5",
            "-2.05",
            "-0.1",
            "0",
            "0.09",
            "0.1",
            "0.11",
            "9",
            "10",
            "1000000000000000000000000",
        ];
        for (at, a) in numbers.iter().enumerate() {
            for (bt, b) in numbers.iter().enumerate() {
                assert_eq!(digits(a).cmp(&digits(b)), at.cmp(&bt), "{a} {b}");
            }
        }
        assert_eq!(digits("1.50"), digits("1.5"));
    }

    #[test]
    fn multiples() {
        for (value, of, expected) in [
            ("0", "5", true),
            ("0", "0", false),
            ("5", "0", false),
            ("15", "5", true),
            ("-15", "5", true),
            ("15", "-5", true),
            ("14", "5", false),
            ("19.90", "0.01", true),
            ("19.905", "0.01", false),
            ("0.3", "0.1", true),
            ("1000", "250", true),
            ("1100", "250", false),
            ("100", "1000", false),
            ("20", "0.5", true),
            ("1.05", "0.35", true),
            ("0.005", "0.025", false),
            ("0.075", "0.025", true),
        ] {
            let found = digits(value).is_multiple_of(&digits(of));
            assert_eq!(found, expected, "{value} of {of}");
        }
    }

    #[test]
    fn multiples_of_long_numbers() {
        // 10^40 + 1, which `u128` does not have, and seven of it.
        let of = "10000000000000000000000000000000000000001";
        let seven = "70000000000000000000000000000000000000007";
        assert!(digits(of).is_multiple_of(&digits(of)));
        assert!(digits(seven).is_multiple_of(&digits(of)));
        assert!(digits(&format!("{seven}000")).is_multiple_of(&digits(of)));
        assert!(!digits(&format!("{seven}1")).is_multiple_of(&digits(of)));
        assert!(!digits("7").is_multiple_of(&digits(of)));
        assert!(digits(seven).is_multiple_of(&digits("7")));
        // The largest divisor for `u128`, and the next.
        let largest = u128::MAX / 10;
        for of in [largest, largest + 1] {
            let (of, more) = (of.to_string(), (of * 9).to_string());
            let nearly = (of.parse::<u128>().expect("it is one") * 9 - 1).to_string();
            assert!(digits(&more).is_multiple_of(&digits(&of)), "{of}");
            assert!(!digits(&nearly).is_multiple_of(&digits(&of)), "{of}");
        }
    }
}
