// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::Date;

use crate::{
    DateError, InputValueResult, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{
        ShortScalar,
        native::{native_scalar, parse_as},
    },
};

impl TryFrom<Date> for crate::Date {
    type Error = DateError;

    fn try_from(value: Date) -> Result<Self, Self::Error> {
        let year = u32::try_from(value.year()).map_err(|_| DateError::OutOfRange)?;
        Self::new(year, u8::from(value.month()).into(), value.day().into())
    }
}

impl TryFrom<crate::Date> for Date {
    type Error = DateError;

    fn try_from(value: crate::Date) -> Result<Self, Self::Error> {
        let part = |part| u8::try_from(part).map_err(|_| DateError::OutOfRange);
        let year = i32::try_from(value.year()).map_err(|_| DateError::OutOfRange)?;
        let month = part(value.month())?.try_into();
        let month = month.map_err(|_| DateError::OutOfRange)?;
        Self::from_calendar_date(year, month, part(value.day())?).map_err(|_| DateError::OutOfRange)
    }
}

/// The date itself, or an error if it has no year of four digits.
fn view(date: Date) -> View<'static> {
    match crate::Date::try_from(date) {
        Ok(date) => View::short(ShortScalar::Date(date)),
        Err(err) => View::error(crate::Error::from(err)),
    }
}

native_scalar!(Date as crate::Date);

impl ScalarType for Date {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<crate::Date, _>(value)
    }

    fn to_value(&self) -> Value {
        self.try_to_value(None).unwrap_or_default()
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(crate::Date::try_from(*self)?.into())
    }

    fn scalar_view(&self) -> View<'_> {
        view(*self)
    }

    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(view(self))
    }
}

#[cfg(test)]
mod tests {
    use time::{Date, macros::date};

    use crate::{ScalarType, Value};

    #[test]
    fn test_date_to_value() {
        let cases = [
            (date!(1994 - 11 - 13), "1994-11-13"),
            (date!(2000 - 01 - 24), "2000-01-24"),
        ];
        for (value, expected) in cases {
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!(
                    "Unexpected Value type when formatting PrimitiveDateTime: {:?}",
                    value
                );
            }
        }
    }

    #[test]
    fn test_date_parse() {
        let cases = [
            ("1994-11-13", date!(1994 - 11 - 13)),
            ("2000-01-24", date!(2000 - 01 - 24)),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <Date as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
