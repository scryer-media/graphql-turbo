use time::{Date, format_description::FormatItem, macros::format_description};

use super::text_view;
use crate::{
    DateError, InputValueResult, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{
        ShortScalar,
        native::{native_scalar, parse_as},
    },
};

const DATE_FORMAT: &[FormatItem<'_>] = format_description!("[year]-[month]-[day]");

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

/// The date itself, or its text if it has a year of more than four digits.
fn view(date: Date) -> View<'static> {
    match date.try_into() {
        Ok(date) => View::short(ShortScalar::Date(date)),
        Err(_) => text_view(date.format(&DATE_FORMAT)),
    }
}

native_scalar!(Date as crate::Date);

impl ScalarType for Date {
    fn parse(value: Value) -> InputValueResult<Self> {
        parse_as::<crate::Date, _>(&value)
    }

    fn to_value(&self) -> Value {
        self.format(&DATE_FORMAT).map_or(Value::Null, Value::String)
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(Value::String(self.format(&DATE_FORMAT)?))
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
