// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    LocalTimeError,
    local_time::read_fraction,
    native::{NativeScalar, native_error, native_scalar, parse_text, returned_short, short_scalar},
    short_text::ShortText,
};
use crate::{InputValueResult, JsonWriter, ScalarType, Value};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

/// The scalar `Duration`: a length of time, in days of 24 hours, hours, minutes
/// and seconds.
///
/// It is text both ways, a duration of ISO 8601 that is the same whenever it
/// starts: `P1DT2H30M`. Weeks, `P2W`, are read too. Years and months, which are
/// not always as long, and a negative one are refused. No feature has to be
/// turned on for it. [`std::time::Duration`] is the same scalar, and is converted
/// with `From`. So are the type of `chrono`, with the feature `chrono-duration`,
/// and the `SignedDuration` of `jiff`, with `TryFrom`.
///
/// Only seconds have a fraction, of up to nine digits. A part may be more than the
/// next one holds, as in `PT90M`. It is written as `PT1H30M`: the largest parts
/// first, without those that are zero, and the digits of a second in groups of
/// three. No time at all is `PT0S`.
///
/// # Examples
///
/// ```
/// use graphql_turbo::Duration;
///
/// let wait = Duration::parse("PT90M")?;
/// assert_eq!(wait.0.as_secs(), 5400);
/// assert_eq!(wait.to_string(), "PT1H30M");
/// # Ok::<_, graphql_turbo::DurationError>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration(pub std::time::Duration);

native_error! {
    /// Why there is no [`Duration`] for a text or for one of another type.
    pub enum DurationError {
        /// The text does not start with a `P`.
        Format => "no P at the start",
        /// It is negative.
        Negative => "a negative duration",
        /// It has years, which are not all as long.
        Years => "years, which are not all as long",
        /// It has months, which are not all as long.
        Months => "months, which are not all as long",
        /// It has weeks, and something else too.
        Weeks => "weeks with something else",
        /// There is no part, or none after the `T`.
        Empty => "no number with a unit",
        /// A number is not followed by `W`, `D`, `H`, `M` or `S`, a part is there
        /// twice, or in another place than it should be.
        Unit => "a part that is unknown or in the wrong place",
        /// A unit has no number.
        Number => "a unit without a number",
        /// Something else than the seconds has a fraction.
        Fraction => "a fraction of something else than a second",
        /// There is no digit after the point.
        EmptyFraction => "no digit after the point",
        /// The seconds have more than nine digits after the point.
        LongFraction => "more than nine digits after the point",
        /// It is longer than 18446744073709551615 seconds, or than the type that is
        /// converted to can hold.
        OutOfRange => "a duration out of range",
    }
}

impl Duration {
    /// Reads the text of a duration, as an argument of the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, DurationError> {
        use DurationError as E;

        let mut rest = match text.as_bytes() {
            [b'P', rest @ ..] => rest,
            [b'-', b'P', ..] => return Err(E::Negative),
            _ => return Err(E::Format),
        };
        let (mut seconds, mut nanos) = (0_u64, 0);
        // The place of the last part among the units, and whether a `T` was there.
        let (mut last, mut time) = (0, false);
        let mut empty = true;
        while !rest.is_empty() {
            if let ([b'T', after @ ..], false) = (rest, time) {
                (rest, time, empty) = (after, true, true);
                continue;
            }
            let part = Part::read(&mut rest)?;
            let (place, unit) = match (part.unit, time) {
                (b'Y', false) => return Err(E::Years),
                (b'M', false) => return Err(E::Months),
                (b'W', false) => (1, WEEK),
                (b'D', false) => (2, DAY),
                (b'H', true) => (3, HOUR),
                (b'M', true) => (4, MINUTE),
                (b'S', true) => (5, 1),
                _ => return Err(E::Unit),
            };
            if last == 1 || place == 1 && last > 1 {
                return Err(E::Weeks);
            }
            if place <= last {
                return Err(E::Unit);
            }
            match part.nanos {
                Some(part) if place == 5 => nanos = part,
                Some(_) => return Err(E::Fraction),
                None => {}
            }
            seconds = part
                .number
                .checked_mul(unit)
                .and_then(|part| seconds.checked_add(part))
                .ok_or(E::OutOfRange)?;
            (last, empty) = (place, false);
        }
        if empty {
            return Err(E::Empty);
        }
        Ok(Self(std::time::Duration::new(seconds, nanos)))
    }

    fn text(self) -> ShortText {
        let mut text = ShortText::new();
        let (seconds, nanos) = (self.0.as_secs(), self.0.subsec_nanos());
        text.push(b'P');
        if seconds >= DAY {
            text.number(seconds / DAY);
            text.push(b'D');
        }
        if seconds > 0 && seconds % DAY == 0 && nanos == 0 {
            return text;
        }
        text.push(b'T');
        for (part, unit) in [
            (seconds % DAY / HOUR, b'H'),
            (seconds % HOUR / MINUTE, b'M'),
        ] {
            if part > 0 {
                text.number(part);
                text.push(unit);
            }
        }
        if seconds % MINUTE > 0 || nanos > 0 || seconds == 0 {
            text.number(seconds % MINUTE);
            text.fraction(nanos);
            text.push(b'S');
        }
        text
    }
}

/// A number and what it is a number of.
struct Part {
    number: u64,
    nanos: Option<u32>,
    unit: u8,
}

impl Part {
    fn read(text: &mut &[u8]) -> Result<Self, DurationError> {
        use DurationError as E;

        let digits = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
        let (number, mut rest) = text.split_at(digits);
        if number.is_empty() {
            return Err(match rest {
                [b'-', ..] => E::Negative,
                _ => E::Number,
            });
        }
        let number = number
            .iter()
            .try_fold(0_u64, |number, digit| {
                let digit = u64::from(digit - b'0');
                number.checked_mul(10)?.checked_add(digit)
            })
            .ok_or(E::OutOfRange)?;
        let mut nanos = None;
        if let [b'.', ..] = rest {
            let (part, after) = read_fraction(rest).map_err(|err| match err {
                LocalTimeError::EmptyFraction => E::EmptyFraction,
                _ => E::LongFraction,
            })?;
            (nanos, rest) = (Some(part), after);
        }
        let (unit, rest) = rest.split_first().ok_or(E::Unit)?;
        *text = rest;
        Ok(Self {
            number,
            nanos,
            unit: *unit,
        })
    }
}

impl From<std::time::Duration> for Duration {
    fn from(value: std::time::Duration) -> Self {
        Self(value)
    }
}

impl From<Duration> for std::time::Duration {
    fn from(value: Duration) -> Self {
        value.0
    }
}

impl NativeScalar for Duration {
    const NAME: &'static str = "Duration";
    const QUALIFIED_NAME: &'static str = "Duration!";
    const DESCRIPTION: &'static str = "A length of time in days of 24 hours, hours, minutes and \
                                       seconds, in the format of ISO 8601, such as `PT1H30M`. It \
                                       is not negative, and has no years or months.";
    const SPECIFIED_BY_URL: Option<&'static str> = None;
    const EXPECTED: &'static str = "a duration such as P1DT2H30M";
}

short_scalar!(Duration, DurationError);

native_scalar!(std::time::Duration as Duration);

impl ScalarType for std::time::Duration {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_text::<Duration, _, _>(value, |text| Duration::parse(text).map(Into::into))
    }

    fn to_value(&self) -> Value {
        Duration(*self).into()
    }

    fn write_json(&self, out: &mut JsonWriter) {
        Duration(*self).write_json(out);
    }

    returned_short!(Duration, Duration);
}

/// Another type that is the scalar, with a `TryFrom` each way. A negative one is
/// an error at its field.
#[cfg(any(feature = "chrono-duration", feature = "jiff"))]
macro_rules! signed_duration {
    ($ty:ty) => {
        $crate::types::native::native_scalar!($ty as $crate::Duration);

        impl $crate::ScalarType for $ty {
            const LOOKS: bool = true;

            fn parse(value: $crate::Value) -> $crate::InputValueResult<Self> {
                Self::parse_ref(&value)
            }

            fn parse_ref(value: &$crate::Value) -> $crate::InputValueResult<Self> {
                $crate::types::native::parse_text::<$crate::Duration, _, _>(value, |text| {
                    $crate::Duration::parse(text)?.try_into()
                })
            }

            fn to_value(&self) -> $crate::Value {
                self.try_to_value(None).unwrap_or_default()
            }

            fn try_to_value(&self, _name: Option<&str>) -> $crate::Result<$crate::Value> {
                Ok($crate::Duration::try_from(*self)?.into())
            }

            fn scalar_view(&self) -> $crate::resolver_utils::View<'_> {
                $crate::types::duration::signed_view((*self).try_into())
            }

            fn into_scalar_returned<'a>(
                self,
                _name: Option<&str>,
            ) -> $crate::resolver_utils::Returned<'a> {
                $crate::resolver_utils::Returned::view($crate::types::duration::signed_view(
                    self.try_into(),
                ))
            }
        }
    };
}
#[cfg(any(feature = "chrono-duration", feature = "jiff"))]
pub(crate) use signed_duration;

#[cfg(any(feature = "chrono-duration", feature = "jiff"))]
pub(crate) fn signed_view(
    value: Result<Duration, DurationError>,
) -> crate::resolver_utils::View<'static> {
    use crate::{resolver_utils::View, types::ShortScalar};

    match value {
        Ok(value) => View::short(ShortScalar::Duration(value)),
        Err(err) => View::error(crate::Error::from(err)),
    }
}
