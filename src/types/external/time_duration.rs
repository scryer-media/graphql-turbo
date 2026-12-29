// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::Duration;

use crate::{DurationError, types::native::converted_scalar};

/// If it is not negative.
impl TryFrom<Duration> for crate::Duration {
    type Error = DurationError;

    fn try_from(value: Duration) -> Result<Self, Self::Error> {
        value
            .try_into()
            .map(Self)
            .map_err(|_| DurationError::Negative)
    }
}

impl TryFrom<crate::Duration> for Duration {
    type Error = DurationError;

    fn try_from(value: crate::Duration) -> Result<Self, Self::Error> {
        value.0.try_into().map_err(|_| DurationError::OutOfRange)
    }
}

converted_scalar!(Duration as Duration);
