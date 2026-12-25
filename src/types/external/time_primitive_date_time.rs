// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use time::PrimitiveDateTime;
#[allow(deprecated, reason = "see `PRIMITIVE_DATE_TIME_FORMAT`")]
use time::format_description::{Component, FormatItem, modifier};

use super::text_view;
use crate::{
    InputValueError, InputValueResult, JsonWriter, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{ShortScalar, ShortText},
};

/// `[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond]`, without the macro for
/// it, which is a crate of its own.
#[allow(
    deprecated,
    reason = "what replaces these is not in the oldest version of `time` that is supported"
)]
const PRIMITIVE_DATE_TIME_FORMAT: &[FormatItem<'_>] = &[
    FormatItem::Component(Component::Year(modifier::Year::default())),
    FormatItem::Literal(b"-"),
    FormatItem::Component(Component::Month(modifier::Month::default())),
    FormatItem::Literal(b"-"),
    FormatItem::Component(Component::Day(modifier::Day::default())),
    FormatItem::Literal(b"T"),
    FormatItem::Component(Component::Hour(modifier::Hour::default())),
    FormatItem::Literal(b":"),
    FormatItem::Component(Component::Minute(modifier::Minute::default())),
    FormatItem::Literal(b":"),
    FormatItem::Component(Component::Second(modifier::Second::default())),
    FormatItem::Literal(b"."),
    FormatItem::Component(Component::Subsecond(modifier::Subsecond::default())),
];

/// The time itself, or why it has no text.
fn view(time: PrimitiveDateTime) -> View<'static> {
    if (0..10_000).contains(&time.year()) {
        View::short(ShortScalar::PrimitiveDateTime(time))
    } else {
        text_view(time.format(&PRIMITIVE_DATE_TIME_FORMAT))
    }
}

/// A local datetime without timezone offset.
///
/// The input/output is a string in ISO 8601 format without timezone, including
/// subseconds. E.g. "2022-01-12T07:30:19.12345".
#[Scalar(internal, name = "LocalDateTime")]
impl ScalarType for PrimitiveDateTime {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(Self::parse(s, &PRIMITIVE_DATE_TIME_FORMAT)?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        self.format(&PRIMITIVE_DATE_TIME_FORMAT)
            .map_or(Value::Null, Value::String)
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(Value::String(self.format(&PRIMITIVE_DATE_TIME_FORMAT)?))
    }

    fn write_json(&self, out: &mut JsonWriter) {
        let mut text = ShortText::new();
        let written = u32::try_from(self.year()).ok().and_then(|year| {
            text.year_month_day(year, u8::from(self.month()).into(), self.day().into());
            text.push(b'T');
            text.hour_minute_second(
                self.hour().into(),
                self.minute().into(),
                self.second().into(),
                0,
            );
            text.shortest_fraction(self.nanosecond());
            text.as_str()
        });
        match written {
            Some(text) => out.raw(text),
            None => out.value(&self.to_value()),
        }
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
    use time::{PrimitiveDateTime, macros::datetime};

    use crate::{ScalarType, Value};

    #[test]
    fn test_primitive_date_time_to_value() {
        let cases = [
            (
                datetime!(2022-01-12 07:30:19.12345),
                "2022-01-12T07:30:19.12345",
            ),
            (datetime!(2022-01-12 07:30:19), "2022-01-12T07:30:19.0"),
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
    fn test_primitive_date_time_parse() {
        let cases = [
            (
                "2022-01-12T07:30:19.12345",
                datetime!(2022-01-12 07:30:19.12345),
            ),
            ("2022-01-12T07:30:19.0", datetime!(2022-01-12 07:30:19)),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <PrimitiveDateTime as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
