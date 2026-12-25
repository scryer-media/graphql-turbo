use std::{
    cmp::Ordering,
    fmt::{self, Display},
    hash::{Hash, Hasher},
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::{
    external::DateText,
    native::{NativeScalar, native_error, native_scalar, parse_text},
};
use crate::{InputValueResult, JsonWriter, ScalarType, Value};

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

    fn new(seconds: i64, nanos: u32, offset: i32) -> Result<Self, DateTimeError> {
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
        let (date, time) = (read_date(date), read_time(time));
        let (date, time) = (date.ok_or(E::Format)?, time.ok_or(E::Format)?);
        let days = date.days()?;
        let seconds = time.seconds()?;
        let (nanos, rest) = read_fraction(rest)?;
        let offset = match *rest {
            [] => return Err(E::MissingOffset),
            [b'Z' | b'z'] => 0,
            [sign @ (b'+' | b'-'), h0, h1, b':', m0, m1] => {
                match (two_digits(h0, h1), two_digits(m0, m1)) {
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
            seconds: days * DAY + i64::from(seconds) - i64::from(offset),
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

    fn text(self) -> DateText {
        let local = self.seconds + i64::from(self.offset);
        let (year, month, day) = civil_from_days(local.div_euclid(DAY));
        // Below 86,400.
        let second = local.rem_euclid(DAY) as u32;
        let mut text = DateText::new();
        text.year_month_day(year, month, day);
        text.separator(b'T');
        text.hour_minute_second(second / 3600, second / 60 % 60, second % 60, self.nanos);
        if self.offset == 0 {
            text.separator(b'Z');
        } else {
            text.offset_seconds(self.offset);
        }
        text
    }
}

/// The numbers of a date that may not exist.
pub(super) struct Civil {
    pub(super) year: u32,
    pub(super) month: u32,
    pub(super) day: u32,
}

impl Civil {
    /// The days since 1970-01-01, if there is such a date.
    pub(super) fn days(&self) -> Result<i64, DateTimeError> {
        let Self { year, month, day } = *self;
        let last = match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return Err(DateTimeError::Month),
        };
        if !(1..=last).contains(&day) {
            return Err(DateTimeError::Day);
        }
        Ok(days_from_civil(year.into(), month.into(), day.into()))
    }
}

/// The numbers of a time that may not exist.
pub(super) struct Clock {
    hour: u32,
    minute: u32,
    second: u32,
}

impl Clock {
    /// The seconds since midnight, if there is such a time.
    pub(super) fn seconds(&self) -> Result<u32, DateTimeError> {
        if self.hour > 23 {
            return Err(DateTimeError::Hour);
        }
        if self.minute > 59 {
            return Err(DateTimeError::Minute);
        }
        match self.second {
            ..=59 => Ok((self.hour * 60 + self.minute) * 60 + self.second),
            60 => Err(DateTimeError::LeapSecond),
            _ => Err(DateTimeError::Second),
        }
    }
}

pub(super) fn two_digits(tens: u8, ones: u8) -> Option<u32> {
    let (tens, ones) = (tens.wrapping_sub(b'0'), ones.wrapping_sub(b'0'));
    (tens < 10 && ones < 10).then(|| u32::from(tens) * 10 + u32::from(ones))
}

pub(super) fn read_date(text: &[u8; 10]) -> Option<Civil> {
    let [y0, y1, y2, y3, b'-', m0, m1, b'-', d0, d1] = *text else {
        return None;
    };
    Some(Civil {
        year: two_digits(y0, y1)? * 100 + two_digits(y2, y3)?,
        month: two_digits(m0, m1)?,
        day: two_digits(d0, d1)?,
    })
}

pub(super) fn read_time(text: &[u8; 8]) -> Option<Clock> {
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
pub(super) fn read_fraction(text: &[u8]) -> Result<(u32, &[u8]), DateTimeError> {
    let Some((b'.', mut rest)) = text.split_first() else {
        return Ok((0, text));
    };
    let mut nanos = 0;
    let mut place = 1_000_000_000;
    while let Some((digit @ b'0'..=b'9', after)) = rest.split_first() {
        place /= 10;
        if place == 0 {
            return Err(DateTimeError::LongFraction);
        }
        nanos += u32::from(digit - b'0') * place;
        rest = after;
    }
    if place == 1_000_000_000 {
        return Err(DateTimeError::EmptyFraction);
    }
    Ok((nanos, rest))
}

/// The days since 1970-01-01, in years that start in March and are counted in
/// eras of 400: <https://howardhinnant.github.io/date_algorithms.html>.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, the month and the day, for days of the years 0000 to 9999.
pub(super) fn civil_from_days(days: i64) -> (u32, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year as u32, month as u32, day as u32)
}

impl Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.text().bare().ok_or(fmt::Error)?)
    }
}

impl FromStr for DateTime {
    type Err = DateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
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

impl Serialize for DateTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DateTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Text;

        impl de::Visitor<'_> for Text {
            type Value = DateTime;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(DateTime::EXPECTED)
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<DateTime, E> {
                DateTime::parse(text).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(Text)
    }
}

impl From<DateTime> for Value {
    fn from(value: DateTime) -> Self {
        Self::String(value.to_string())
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

native_scalar!(DateTime as DateTime);

/// Reads the scalar into the type of another crate.
#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
pub(super) fn parse_date_time<T>(value: Value) -> InputValueResult<T>
where
    T: crate::InputType + TryFrom<DateTime, Error = DateTimeError>,
{
    parse_text::<DateTime, _, _>(value, |text| DateTime::parse(text)?.try_into())
}

impl ScalarType for DateTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        parse_text::<Self, _, _>(value, Self::parse)
    }

    fn is_valid(value: &Value) -> bool {
        matches!(value, Value::String(_))
    }

    fn to_value(&self) -> Value {
        (*self).into()
    }

    fn write_json(&self, out: &mut JsonWriter) {
        match self.text().as_str() {
            Some(text) => out.raw(text),
            None => out.display(self),
        }
    }
}
