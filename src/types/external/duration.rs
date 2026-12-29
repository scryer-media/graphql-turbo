// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use chrono::Duration;

use crate::{DurationError, types::native::converted_scalar};

/// If it is not negative.
impl TryFrom<Duration> for crate::Duration {
    type Error = DurationError;

    fn try_from(value: Duration) -> Result<Self, Self::Error> {
        value
            .to_std()
            .map(Self)
            .map_err(|_| DurationError::Negative)
    }
}

impl TryFrom<crate::Duration> for Duration {
    type Error = DurationError;

    fn try_from(value: crate::Duration) -> Result<Self, Self::Error> {
        Self::from_std(value.0).map_err(|_| DurationError::OutOfRange)
    }
}

converted_scalar!(Duration as Duration);
