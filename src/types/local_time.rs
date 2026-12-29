// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    native::{NativeScalar, native_error, short_scalar},
    short_text::ShortText,
};

/// The scalar `LocalTime`: a time of day, without a date or an offset from UTC.
///
/// It is text both ways, the `partial-time` of [RFC 3339], as the scalar's
/// [specification] has it. No feature has to be turned on for it. The times of
/// `time`, `jiff` and `chrono` are the same scalar, and are converted with `TryFrom`.
///
/// Up to nine digits of a second are read, and a text with more is refused rather
/// than rounded. They are written in groups of three, as many as are needed, and
/// left out if they are zero. A leap second, `23:59:60`, is refused.
///
/// [RFC 3339]: https://datatracker.ietf.org/doc/html/rfc3339#section-5.6
/// [specification]: https://scalars.graphql.org/chillicream/local-time.html
///
/// # Examples
///
/// ```
/// use graphql_turbo::LocalTime;
///
/// let opens = LocalTime::parse("09:30:00")?;
/// assert_eq!((opens.hour(), opens.minute()), (9, 30));
/// assert!(opens < LocalTime::new(17, 0, 0, 0)?);
/// # Ok::<_, graphql_turbo::LocalTimeError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalTime {
    /// Since midnight, below 86,400.
    seconds: u32,
    /// Below 1,000,000,000.
    nanos: u32,
}

native_error! {
    /// Why there is no [`LocalTime`] for a text, for numbers or for a time of
    /// another type.
    pub enum LocalTimeError {
        /// The text does not start with three times two digits with a `:` between
        /// them.
        Format => "no hh:mm:ss at the start",
        /// The hour is not one of 0 to 23.
        Hour => "an hour not from 00 to 23",
        /// The minute is not one of 0 to 59.
        Minute => "a minute not from 00 to 59",
        /// The second is not one of 0 to 59.
        Second => "a second not from 00 to 59",
        /// It is a leap second.
        LeapSecond => "a leap second",
        /// There is no digit after the point.
        EmptyFraction => "no digit after the point",
        /// The second has more than nine digits after the point.
        LongFraction => "more than nine digits after the point",
        /// There are more nanoseconds than a second has.
        Nanoseconds => "more nanoseconds than a second has",
        /// Something is after the time, such as an offset from UTC.
        Trailing => "something after the time, which has no offset",
    }
}

impl LocalTime {
    /// A time of day.
    ///
    /// # Errors
    ///
    /// If there is no such time, or there are 1,000,000,000 nanoseconds or more.
    pub fn new(hour: u32, minute: u32, second: u32, nanos: u32) -> Result<Self, LocalTimeError> {
        let time = Clock {
            hour,
            minute,
            second,
        };
        time.check()?.with_nanos(nanos)
    }

    /// Reads the text of a time, as an argument of the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, LocalTimeError> {
        use LocalTimeError as E;

        let (time, rest) = text.as_bytes().split_first_chunk().ok_or(E::Format)?;
        let time = read(time).ok_or(E::Format)?.check()?;
        match read_fraction(rest)? {
            (nanos, []) => time.with_nanos(nanos),
            _ => Err(E::Trailing),
        }
    }

    fn with_nanos(self, nanos: u32) -> Result<Self, LocalTimeError> {
        if nanos >= 1_000_000_000 {
            return Err(LocalTimeError::Nanoseconds);
        }
        Ok(Self { nanos, ..self })
    }

    /// The hour, 0 to 23.
    #[must_use]
    pub fn hour(self) -> u32 {
        self.seconds / 3600
    }

    /// The minute, 0 to 59.
    #[must_use]
    pub fn minute(self) -> u32 {
        self.seconds / 60 % 60
    }

    /// The second, 0 to 59.
    #[must_use]
    pub fn second(self) -> u32 {
        self.seconds % 60
    }

    /// The nanoseconds after the second, below 1,000,000,000.
    #[must_use]
    pub fn subsec_nanos(self) -> u32 {
        self.nanos
    }

    /// The whole seconds since midnight.
    pub(super) fn seconds(self) -> u32 {
        self.seconds
    }

    fn text(self) -> ShortText {
        let mut text = ShortText::new();
        text.hour_minute_second(self.hour(), self.minute(), self.second(), self.nanos);
        text
    }
}

/// The numbers of a time that may not exist.
pub(super) struct Clock {
    hour: u32,
    minute: u32,
    second: u32,
}

impl Clock {
    /// The time, if there is one.
    pub(super) fn check(self) -> Result<LocalTime, LocalTimeError> {
        if self.hour > 23 {
            return Err(LocalTimeError::Hour);
        }
        if self.minute > 59 {
            return Err(LocalTimeError::Minute);
        }
        match self.second {
            ..=59 => Ok(LocalTime {
                seconds: (self.hour * 60 + self.minute) * 60 + self.second,
                nanos: 0,
            }),
            60 => Err(LocalTimeError::LeapSecond),
            _ => Err(LocalTimeError::Second),
        }
    }
}

pub(super) fn two_digits(tens: u8, ones: u8) -> Option<u32> {
    let (tens, ones) = (tens.wrapping_sub(b'0'), ones.wrapping_sub(b'0'));
    (tens < 10 && ones < 10).then(|| u32::from(tens) * 10 + u32::from(ones))
}

/// The time in a text that looks like one.
pub(super) fn read(text: &[u8; 8]) -> Option<Clock> {
    let [h0, h1, b':', m0, m1, b':', s0, s1] = *text else {
        return None;
    };
    Some(Clock {
        hour: two_digits(h0, h1)?,
        minute: two_digits(m0, m1)?,
        second: two_digits(s0, s1)?,
    })
}

/// The nanoseconds of a fraction, if the text starts with one, and what is
/// after it.
pub(super) fn read_fraction(text: &[u8]) -> Result<(u32, &[u8]), LocalTimeError> {
    let Some((b'.', mut rest)) = text.split_first() else {
        return Ok((0, text));
    };
    let mut nanos = 0;
    let mut place = 1_000_000_000;
    while let Some((digit @ b'0'..=b'9', after)) = rest.split_first() {
        place /= 10;
        if place == 0 {
            return Err(LocalTimeError::LongFraction);
        }
        nanos += u32::from(digit - b'0') * place;
        rest = after;
    }
    if place == 1_000_000_000 {
        return Err(LocalTimeError::EmptyFraction);
    }
    Ok((nanos, rest))
}

impl NativeScalar for LocalTime {
    const NAME: &'static str = "LocalTime";
    const QUALIFIED_NAME: &'static str = "LocalTime!";
    const DESCRIPTION: &'static str = "A time of day without a date or an offset from UTC, in the \
                                       format of RFC 3339, such as `12:30:00`.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/local-time.html");
    const EXPECTED: &'static str = "a time without an offset, such as 12:30:00";
}

short_scalar!(LocalTime, LocalTimeError);
