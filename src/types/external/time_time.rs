// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::Time;

use crate::{LocalTime, LocalTimeError, types::native::converted_scalar};

impl TryFrom<Time> for LocalTime {
    type Error = LocalTimeError;

    fn try_from(value: Time) -> Result<Self, Self::Error> {
        let (hour, minute, second, nanos) = value.as_hms_nano();
        Self::new(hour.into(), minute.into(), second.into(), nanos)
    }
}

impl TryFrom<LocalTime> for Time {
    type Error = LocalTimeError;

    fn try_from(value: LocalTime) -> Result<Self, Self::Error> {
        let hour = u8::try_from(value.hour()).map_err(|_| LocalTimeError::Hour)?;
        let minute = u8::try_from(value.minute()).map_err(|_| LocalTimeError::Minute)?;
        let second = u8::try_from(value.second()).map_err(|_| LocalTimeError::Second)?;
        Self::from_hms_nano(hour, minute, second, value.subsec_nanos())
            .map_err(|_| LocalTimeError::Nanoseconds)
    }
}

converted_scalar!(Time as LocalTime);
