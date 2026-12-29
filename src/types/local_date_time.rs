// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt;

use super::{
    Date, DateError, LocalTime, LocalTimeError,
    native::{NativeScalar, short_scalar},
    short_text::ShortText,
};

/// The scalar `LocalDateTime`: a date and a time of day, without an offset from UTC.
///
/// It is the text of a `DateTime` without the offset, both ways, as the scalar's
/// [specification] has it. The types of `chrono`, `time` and `jiff` are read and written
/// through this one.
///
/// [specification]: https://scalars.graphql.org/chillicream/local-date-time.html
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalDateTime {
    pub(crate) date: Date,
    pub(crate) time: LocalTime,
}

/// Why there is no [`LocalDateTime`] for a text or a value of another type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalDateTimeError {
    /// The text does not start with a date, a `T` and a time.
    Format,
    Date(DateError),
    Time(LocalTimeError),
}

impl fmt::Display for LocalDateTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => f.write_str("no YYYY-MM-DDThh:mm:ss at the start"),
            Self::Date(err) => err.fmt(f),
            Self::Time(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for LocalDateTimeError {}

impl From<DateError> for LocalDateTimeError {
    fn from(err: DateError) -> Self {
        match err {
            DateError::Format => Self::Format,
            err => Self::Date(err),
        }
    }
}

impl From<LocalTimeError> for LocalDateTimeError {
    fn from(err: LocalTimeError) -> Self {
        match err {
            LocalTimeError::Format => Self::Format,
            err => Self::Time(err),
        }
    }
}

impl LocalDateTime {
    /// One of the two parts that another type has.
    pub(crate) fn of<D, T>(date: D, time: T) -> Result<Self, LocalDateTimeError>
    where
        Date: TryFrom<D, Error = DateError>,
        LocalTime: TryFrom<T, Error = LocalTimeError>,
    {
        Ok(Self {
            date: date.try_into()?,
            time: time.try_into()?,
        })
    }

    fn parse(text: &str) -> Result<Self, LocalDateTimeError> {
        let (date, time) = text
            .split_once(['T', 't'])
            .ok_or(LocalDateTimeError::Format)?;
        Ok(Self {
            date: Date::parse(date)?,
            time: LocalTime::parse(time)?,
        })
    }

    fn text(self) -> ShortText {
        let Self { date, time } = self;
        let mut text = ShortText::new();
        text.year_month_day(date.year(), date.month(), date.day());
        text.push(b'T');
        text.hour_minute_second(
            time.hour(),
            time.minute(),
            time.second(),
            time.subsec_nanos(),
        );
        text
    }
}

impl NativeScalar for LocalDateTime {
    const NAME: &'static str = "LocalDateTime";
    const QUALIFIED_NAME: &'static str = "LocalDateTime!";
    const DESCRIPTION: &'static str = "A date and time without an offset from UTC, in the \
                                       format of RFC 3339 but for that, such as \
                                       `2024-02-29T12:30:00`.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/local-date-time.html");
    const EXPECTED: &'static str = "a date and time without an offset, such as 2024-02-29T12:30:00";
}

short_scalar!(LocalDateTime, LocalDateTimeError);
