use chrono::Duration;

use crate::{
    DurationError, InputValueResult, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::native::{ShortScalar, native_scalar, parse_text},
};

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

native_scalar!(Duration as crate::Duration);

/// A negative one is an error at its field.
impl ScalarType for Duration {
    fn parse(value: Value) -> InputValueResult<Self> {
        parse_text::<crate::Duration, _, _>(&value, |text| crate::Duration::parse(text)?.try_into())
    }

    fn to_value(&self) -> Value {
        self.try_to_value(None).unwrap_or_default()
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(crate::Duration::try_from(*self)?.into())
    }

    fn scalar_view(&self) -> View<'_> {
        match crate::Duration::try_from(*self) {
            Ok(value) => View::short(ShortScalar::Duration(value)),
            Err(err) => View::error(crate::Error::from(err)),
        }
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(match crate::Duration::try_from(self) {
            Ok(value) => View::short(ShortScalar::Duration(value)),
            Err(err) => View::error(crate::Error::from(err)),
        })
    }
}
