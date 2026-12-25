use chrono::Duration;

use crate::{DurationError, types::duration::signed_duration};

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

signed_duration!(Duration);
