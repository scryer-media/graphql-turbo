// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use jiff::tz::TimeZone;

use crate::{
    InputValueResult, JsonWriter, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::native::{
        InlineText, NativeScalar, ShortScalar, native_error, native_scalar, parse_text,
    },
};

native_error! {
    /// Why there is no time zone for a text, or no text for a time zone.
    pub enum TimeZoneError {
        /// The time zones that the program has do not include it.
        Unknown => "an unknown time zone",
        /// It is an offset, or rules without a name.
        Unnamed => "a time zone without a name",
    }
}

fn name(zone: &TimeZone) -> Result<&str, TimeZoneError> {
    zone.iana_name().ok_or(TimeZoneError::Unnamed)
}

impl NativeScalar for TimeZone {
    const NAME: &'static str = "TimeZone";
    const QUALIFIED_NAME: &'static str = "TimeZone!";
    const DESCRIPTION: &'static str =
        "The name of a time zone of the IANA, such as `Europe/Vienna`.";
    const SPECIFIED_BY_URL: Option<&'static str> = Some("http://www.iana.org/time-zones");
    const EXPECTED: &'static str = "the name of a time zone, such as Europe/Vienna";

    /// A schema may have the time zones of both crates.
    #[cfg(feature = "chrono-tz")]
    fn known_as() -> &'static str {
        std::any::type_name::<chrono_tz::Tz>()
    }
}

native_scalar!(TimeZone as TimeZone);

/// The time zones are those that `jiff` finds. The library turns on none of its features
/// for that, and without one there is only `UTC`.
impl ScalarType for TimeZone {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_text::<Self, _, _>(value, |text| {
            Self::get(text)
                .ok()
                // `Etc/Unknown` is found, and is none.
                .filter(|zone| zone.iana_name().is_some())
                .ok_or(TimeZoneError::Unknown)
        })
    }

    fn to_value(&self) -> Value {
        self.try_to_value(None).unwrap_or_default()
    }

    fn try_to_value(&self, _name: Option<&str>) -> crate::Result<Value> {
        Ok(Value::from(name(self)?))
    }

    fn write_json(&self, out: &mut JsonWriter) {
        match name(self) {
            Ok(name) => out.string(name),
            Err(_) => out.null(),
        }
    }

    fn scalar_view(&self) -> View<'_> {
        match name(self) {
            Ok(_) => View::scalar(self),
            Err(err) => View::error(crate::Error::from(err)),
        }
    }

    // Most names have at most 22 bytes.
    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(match name(&self) {
            Ok(name) => match InlineText::of(&name) {
                Some(text) => View::short(ShortScalar::Text(text)),
                None => View::value(name.into()),
            },
            Err(err) => View::error(crate::Error::from(err)),
        })
    }
}
