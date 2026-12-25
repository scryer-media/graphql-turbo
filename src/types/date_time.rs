// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cmp::Ordering,
    hash::{Hash, Hasher},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{
    Date, DateError, LocalTimeError, date, local_time,
    native::{NativeScalar, native_error, short_scalar},
    short_text::ShortText,
};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// `0000-01-01T00:00:00` and `9999-12-31T23:59:59`, which are the first and the
/// last second that the format has a text for, in seconds since 1970.
const FIRST: i64 = -62_167_219_200;
const LAST: i64 = 253_402_300_799;

/// The scalar `DateTime`: an instant, and the offset from UTC that it is
/// written with.
///
/// It is text in the format of [RFC 3339], both ways, as the scalar's
/// [specification] has it. No feature has to be turned on for it. The dates of
/// `chrono`, `time` and `jiff` are the same scalar, and are converted with
/// `TryFrom`.
///
/// The offset is needed: a time without one is not an instant. It is at most
/// 23:59, in whole minutes, and the year has four digits. Up to nine digits of a
/// second are read, and a text with more is refused rather than rounded. They
/// are written in groups of three, as many as are needed, and left out if they
/// are zero. An offset of zero is written `Z`. A leap second, `23:59:60`, is
/// refused: a count of seconds since 1970 has no place for it.
///
/// Two are equal, and one is before the other, by the instant alone:
/// `12:00:00Z` and `13:00:00+01:00` are equal, and have the same hash.
///
/// [RFC 3339]: https://datatracker.ietf.org/doc/html/rfc3339
/// [specification]: https://scalars.graphql.org/chillicream/date-time.html
///
/// # Examples
///
/// ```
/// use graphql_turbo::DateTime;
///
/// let start = DateTime::parse("2024-02-29T12:30:00+01:00")?;
/// assert_eq!(start.unix_seconds(), 1_709_206_200);
/// assert_eq!(start.with_offset(0)?.to_string(), "2024-02-29T11:30:00Z");
/// # Ok::<_, graphql_turbo::DateTimeError>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct DateTime {
    /// Since 1970. With the offset added it is from `FIRST` to `LAST`.
    seconds: i64,
    /// Below 1,000,000,000, and counted forward, also before 1970.
    nanos: u32,
    /// In seconds: whole minutes, and less than a day.
    offset: i32,
}

native_error! {
    /// Why there is no [`DateTime`] for a text, a number or a date of another type.
    pub enum DateTimeError {
        /// The text does not start with a date, a `T` and a time.
        Format => "no YYYY-MM-DDThh:mm:ss at the start",
        /// The month is not one of 01 to 12.
        Month => "no such month",
        /// The month does not have the day.
        Day => "no such day in the month",
        /// The hour is not one of 00 to 23.
        Hour => "an hour not from 00 to 23",
        /// The minute is not one of 00 to 59.
        Minute => "a minute not from 00 to 59",
        /// The second is not one of 00 to 59.
        Second => "a second not from 00 to 59",
        /// It is a leap second.
        LeapSecond => "a leap second",
        /// There is no digit after the point.
        EmptyFraction => "no digit after the point",
        /// The second has more than nine digits after the point.
        LongFraction => "more than nine digits after the point",
        /// There is no offset from UTC.
        MissingOffset => "no offset from UTC",
        /// The offset from UTC is not `Z` or whole minutes from -23:59 to +23:59.
        Offset => "an offset that is not Z or from -23:59 to +23:59",
        /// There are more nanoseconds than a second has.
        Nanoseconds => "more nanoseconds than a second has",
        /// The year is not one of 0000 to 9999, or the type that is converted to
        /// does not have the instant.
        OutOfRange => "a date out of range",
    }
}

impl From<DateError> for DateTimeError {
    fn from(err: DateError) -> Self {
        match err {
            DateError::Format => Self::Format,
            DateError::Month => Self::Month,
            DateError::Day => Self::Day,
            DateError::OutOfRange => Self::OutOfRange,
        }
    }
}

impl From<LocalTimeError> for DateTimeError {
    fn from(err: LocalTimeError) -> Self {
        match err {
            LocalTimeError::Format => Self::Format,
            LocalTimeError::Hour => Self::Hour,
            LocalTimeError::Minute => Self::Minute,
            LocalTimeError::Second => Self::Second,
            LocalTimeError::LeapSecond => Self::LeapSecond,
            LocalTimeError::EmptyFraction => Self::EmptyFraction,
            LocalTimeError::LongFraction => Self::LongFraction,
            LocalTimeError::Nanoseconds => Self::Nanoseconds,
            // What is after the time is the offset.
            LocalTimeError::Trailing => Self::Offset,
        }
    }
}

impl DateTime {
    /// An instant in seconds since 1970-01-01T00:00:00Z and the nanoseconds
    /// after it, with an offset of zero.
    ///
    /// # Errors
    ///
    /// If there are 1,000,000,000 nanoseconds or more, or the year is not one of
    /// 0000 to 9999.
    pub fn from_unix(seconds: i64, nanos: u32) -> Result<Self, DateTimeError> {
        Self::new(seconds, nanos, 0)
    }

    /// The same instant with another offset from UTC, in seconds, positive to
    /// the east.
    ///
    /// # Errors
    ///
    /// If the offset is not of whole minutes from -23:59 to +23:59, or the year
    /// is not one of 0000 to 9999 there.
    pub fn with_offset(self, seconds: i32) -> Result<Self, DateTimeError> {
        Self::new(self.seconds, self.nanos, seconds)
    }

    /// Only where the offset puts it does the year have to be one of 0000 to 9999.
    pub(super) fn new(seconds: i64, nanos: u32, offset: i32) -> Result<Self, DateTimeError> {
        if nanos >= 1_000_000_000 {
            return Err(DateTimeError::Nanoseconds);
        }
        if i64::from(offset).abs() >= DAY || i64::from(offset) % MINUTE != 0 {
            return Err(DateTimeError::Offset);
        }
        match seconds.checked_add(i64::from(offset)) {
            Some(FIRST..=LAST) => Ok(Self {
                seconds,
                nanos,
                offset,
            }),
            _ => Err(DateTimeError::OutOfRange),
        }
    }

    /// Reads the text of a date and time, as an argument of the scalar is read.
    ///
    /// The `T` and the `Z` may be lowercase. An offset of `-00:00` is that of
    /// UTC.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, DateTimeError> {
        use DateTimeError as E;

        let (date, rest) = text.as_bytes().split_first_chunk().ok_or(E::Format)?;
        let [b'T' | b't', rest @ ..] = rest else {
            return Err(E::Format);
        };
        let (time, rest) = rest.split_first_chunk().ok_or(E::Format)?;
        // Both have to look right before either is said to be out of range.
        let date = date::read(date).ok_or(E::Format)?;
        let time = local_time::read(time).ok_or(E::Format)?;
        let date = date.check()?;
        let time = time.check()?;
        let (nanos, rest) = local_time::read_fraction(rest)?;
        let offset = match *rest {
            [] => return Err(E::MissingOffset),
            [b'Z' | b'z'] => 0,
            [sign @ (b'+' | b'-'), h0, h1, b':', m0, m1] => {
                match (
                    local_time::two_digits(h0, h1),
                    local_time::two_digits(m0, m1),
                ) {
                    (Some(hours @ 0..=23), Some(minutes @ 0..=59)) => {
                        let seconds = (hours * 60 + minutes) as i32 * 60;
                        if sign == b'-' { -seconds } else { seconds }
                    }
                    _ => return Err(E::Offset),
                }
            }
            _ => return Err(E::Offset),
        };
        Ok(Self {
            seconds: date.days() * DAY + i64::from(time.seconds()) - i64::from(offset),
            nanos,
            offset,
        })
    }

    /// The seconds since 1970-01-01T00:00:00Z, which are negative before it.
    #[must_use]
    pub fn unix_seconds(self) -> i64 {
        self.seconds
    }

    /// The nanoseconds after [`unix_seconds`](Self::unix_seconds).
    #[must_use]
    pub fn subsec_nanos(self) -> u32 {
        self.nanos
    }

    /// The offset from UTC that it is written with, in seconds, positive to the
    /// east.
    #[must_use]
    pub fn offset_seconds(self) -> i32 {
        self.offset
    }

    /// The days since 1970-01-01 of its date in UTC.
    pub(super) fn utc_days(self) -> i64 {
        self.seconds.div_euclid(DAY)
    }

    fn text(self) -> ShortText {
        let local = self.seconds + i64::from(self.offset);
        let date = Date::from_days(local.div_euclid(DAY));
        // Below 86,400.
        let second = local.rem_euclid(DAY) as u32;
        let mut text = ShortText::new();
        text.year_month_day(date.year(), date.month(), date.day());
        text.push(b'T');
        text.hour_minute_second(second / 3600, second / 60 % 60, second % 60, self.nanos);
        if self.offset == 0 {
            text.push(b'Z');
        } else {
            text.offset_seconds(self.offset);
        }
        text
    }
}

impl PartialEq for DateTime {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for DateTime {}

impl PartialOrd for DateTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DateTime {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.seconds, self.nanos).cmp(&(other.seconds, other.nanos))
    }
}

impl Hash for DateTime {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.seconds, self.nanos).hash(state);
    }
}

/// With an offset of zero.
impl TryFrom<SystemTime> for DateTime {
    type Error = DateTimeError;

    fn try_from(time: SystemTime) -> Result<Self, Self::Error> {
        let whole = |duration: Duration| {
            i64::try_from(duration.as_secs()).map_err(|_| DateTimeError::OutOfRange)
        };
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Self::from_unix(whole(after)?, after.subsec_nanos()),
            Err(err) => {
                let before = err.duration();
                match before.subsec_nanos() {
                    0 => Self::from_unix(-whole(before)?, 0),
                    nanos => Self::from_unix(-whole(before)? - 1, 1_000_000_000 - nanos),
                }
            }
        }
    }
}

impl TryFrom<DateTime> for SystemTime {
    type Error = DateTimeError;

    fn try_from(value: DateTime) -> Result<Self, Self::Error> {
        let whole = Duration::from_secs(value.seconds.unsigned_abs());
        let start = if value.seconds < 0 {
            UNIX_EPOCH.checked_sub(whole)
        } else {
            UNIX_EPOCH.checked_add(whole)
        };
        start
            .and_then(|start| start.checked_add(Duration::from_nanos(value.nanos.into())))
            .ok_or(DateTimeError::OutOfRange)
    }
}

impl NativeScalar for DateTime {
    const NAME: &'static str = "DateTime";
    const QUALIFIED_NAME: &'static str = "DateTime!";
    const DESCRIPTION: &'static str = "A date and time with its offset from UTC, in the format \
                                       of RFC 3339, such as `2024-02-29T12:30:00Z`.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/date-time.html");
    const EXPECTED: &'static str =
        "a date and time with an offset from UTC, such as 2024-02-29T12:30:00Z";
}

short_scalar!(DateTime, DateTimeError);
