// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    DateTime,
    local_time::two_digits,
    native::{NativeScalar, native_error, short_scalar},
    short_text::ShortText,
};

/// 0000-01-01 and 9999-12-31, in days since 1970-01-01.
const FIRST: i64 = -719_528;
const LAST: i64 = 2_932_896;

/// The scalar `Date`: a day of the calendar, without a time.
///
/// It is text both ways, the `full-date` of [RFC 3339], as the scalar's
/// [specification] has it: a year of four digits, a month and a day of two. No
/// feature has to be turned on for it. The dates of `chrono`, `time` and `jiff`
/// are the same scalar, and are converted with `TryFrom`.
///
/// The specification has it be the date in UTC, and so is the one that is made of
/// a [`DateTime`].
///
/// [RFC 3339]: https://datatracker.ietf.org/doc/html/rfc3339#section-5.6
/// [specification]: https://scalars.graphql.org/chillicream/date.html
///
/// # Examples
///
/// ```
/// use graphql_turbo::{Date, DateTime};
///
/// let date = Date::parse("2024-02-29")?;
/// assert_eq!((date.year(), date.month(), date.day()), (2024, 2, 29));
///
/// let evening = DateTime::parse("2023-12-24T23:00:00-05:00").unwrap();
/// assert_eq!(Date::try_from(evening)?.to_string(), "2023-12-25");
/// # Ok::<_, graphql_turbo::DateError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

native_error! {
    /// Why there is no [`Date`] for a text, for numbers or for a date of another
    /// type.
    pub enum DateError {
        /// The text is not four digits, two and two, with a `-` between them.
        Format => "no YYYY-MM-DD",
        /// The month is not one of 1 to 12.
        Month => "no such month",
        /// The month does not have the day.
        Day => "no such day in the month",
        /// The year is not one of 0 to 9999, or the type that is converted to does
        /// not have the date.
        OutOfRange => "a date out of range",
    }
}

impl Date {
    /// The day of a month, which counts from one, as the day does.
    ///
    /// # Errors
    ///
    /// If there is no such day, or the year is not one of 0 to 9999.
    pub fn new(year: u32, month: u32, day: u32) -> Result<Self, DateError> {
        Civil { year, month, day }.check()
    }

    /// Reads the text of a date, as an argument of the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, DateError> {
        let text = text.as_bytes().try_into().map_err(|_| DateError::Format)?;
        read(text).ok_or(DateError::Format)?.check()
    }

    /// The year, 0 to 9999.
    #[must_use]
    pub fn year(self) -> u32 {
        self.year.into()
    }

    /// The month, 1 to 12.
    #[must_use]
    pub fn month(self) -> u32 {
        self.month.into()
    }

    /// The day, 1 to 31.
    #[must_use]
    pub fn day(self) -> u32 {
        self.day.into()
    }

    /// The days since 1970-01-01, in years that start in March and are counted in
    /// eras of 400: <https://howardhinnant.github.io/date_algorithms.html>.
    pub(super) fn days(self) -> i64 {
        let (year, month, day) = (self.year.into(), i64::from(self.month), i64::from(self.day));
        let year: i64 = if month <= 2 { year - 1 } else { year };
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    /// For days of the years 0000 to 9999.
    pub(super) fn from_days(days: i64) -> Self {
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
        Self {
            year: year as u16,
            month: month as u8,
            day: day as u8,
        }
    }

    fn text(self) -> ShortText {
        let mut text = ShortText::new();
        text.year_month_day(self.year(), self.month(), self.day());
        text
    }
}

/// The numbers of a date that may not exist.
pub(super) struct Civil {
    year: u32,
    month: u32,
    day: u32,
}

impl Civil {
    /// The date, if there is one.
    pub(super) fn check(self) -> Result<Date, DateError> {
        let Self { year, month, day } = self;
        let last = match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return Err(DateError::Month),
        };
        if !(1..=last).contains(&day) {
            return Err(DateError::Day);
        }
        if year > 9999 {
            return Err(DateError::OutOfRange);
        }
        Ok(Date {
            year: year as u16,
            month: month as u8,
            day: day as u8,
        })
    }
}

/// The date in a text that looks like one.
pub(super) fn read(text: &[u8; 10]) -> Option<Civil> {
    let [y0, y1, y2, y3, b'-', m0, m1, b'-', d0, d1] = *text else {
        return None;
    };
    Some(Civil {
        year: two_digits(y0, y1)? * 100 + two_digits(y2, y3)?,
        month: two_digits(m0, m1)?,
        day: two_digits(d0, d1)?,
    })
}

/// The date in UTC. It may be a day off the years that there are.
impl TryFrom<DateTime> for Date {
    type Error = DateError;

    fn try_from(value: DateTime) -> Result<Self, Self::Error> {
        match value.utc_days() {
            days @ FIRST..=LAST => Ok(Self::from_days(days)),
            _ => Err(DateError::OutOfRange),
        }
    }
}

impl NativeScalar for Date {
    const NAME: &'static str = "Date";
    const QUALIFIED_NAME: &'static str = "Date!";
    const DESCRIPTION: &'static str =
        "A date without a time, in the format of RFC 3339, such as `2024-02-29`.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/date.html");
    const EXPECTED: &'static str = "a date such as 2024-02-29";
}

short_scalar!(Date, DateError);
