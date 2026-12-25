// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use jiff::{
    SignedDuration, Span, Timestamp, Zoned,
    civil::{Date, Time},
    fmt::temporal::SpanParser,
    tz::{Offset, TimeZone},
};

use crate::{
    DateError, DateTimeError, DurationError, InputValueError, InputValueResult, JsonWriter,
    LocalTime, LocalTimeError, Scalar, ScalarType, Value,
    resolver_utils::{Returned, View},
    types::{
        duration::signed_duration,
        native::{InlineText, ShortScalar, checked_short, native_scalar, parse_as, returned_short},
    },
};

/// The `printf`-style format string for serializing [`Date`].
const DATE_FORMAT: &str = "%Y-%m-%d";

/// The `printf`-style format string for serializing [`Time`].
const TIME_FORMAT: &str = "%H:%M:%S%.f";

impl TryFrom<Date> for crate::Date {
    type Error = DateError;

    fn try_from(value: Date) -> Result<Self, Self::Error> {
        let part = |part: i8| u32::from(part.unsigned_abs());
        let year = u32::try_from(value.year()).map_err(|_| DateError::OutOfRange)?;
        Self::new(year, part(value.month()), part(value.day()))
    }
}

impl TryFrom<crate::Date> for Date {
    type Error = DateError;

    fn try_from(value: crate::Date) -> Result<Self, Self::Error> {
        let part = |part| i8::try_from(part).map_err(|_| DateError::OutOfRange);
        let year = i16::try_from(value.year()).map_err(|_| DateError::OutOfRange)?;
        Self::new(year, part(value.month())?, part(value.day())?).map_err(|_| DateError::OutOfRange)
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

    fn write_json(&self, out: &mut JsonWriter) {
        match crate::Date::try_from(*self) {
            Ok(_) => out.display(self.strftime(DATE_FORMAT)),
            Err(_) => out.null(),
        }
    }

    checked_short!(
        JiffDate(Date),
        DateError,
        |value| crate::Date::try_from(value).map(|_| value),
        |value| value.strftime(DATE_FORMAT).to_string()
    );
}

impl TryFrom<Time> for LocalTime {
    type Error = LocalTimeError;

    fn try_from(value: Time) -> Result<Self, Self::Error> {
        let part = |part: i8| u32::from(part.unsigned_abs());
        Self::new(
            part(value.hour()),
            part(value.minute()),
            part(value.second()),
            value.subsec_nanosecond().unsigned_abs(),
        )
    }
}

impl TryFrom<LocalTime> for Time {
    type Error = LocalTimeError;

    fn try_from(value: LocalTime) -> Result<Self, Self::Error> {
        let hour = i8::try_from(value.hour()).map_err(|_| LocalTimeError::Hour)?;
        let minute = i8::try_from(value.minute()).map_err(|_| LocalTimeError::Minute)?;
        let second = i8::try_from(value.second()).map_err(|_| LocalTimeError::Second)?;
        i32::try_from(value.subsec_nanos())
            .ok()
            .and_then(|nanos| Self::new(hour, minute, second, nanos).ok())
            .ok_or(LocalTimeError::Nanoseconds)
    }
}

native_scalar!(Time as LocalTime);

impl ScalarType for Time {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<LocalTime, _>(value)
    }

    fn to_value(&self) -> Value {
        Value::String(self.strftime(TIME_FORMAT).to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.display(self.strftime(TIME_FORMAT));
    }

    returned_short!(JiffTime, |value| value);
}

impl TryFrom<Timestamp> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: Timestamp) -> Result<Self, Self::Error> {
        with_offset(value, 0)
    }
}

fn with_offset(value: Timestamp, offset: i32) -> Result<crate::DateTime, DateTimeError> {
    // Before 1970 the nanoseconds are negative too.
    let nanos = value.subsec_nanosecond();
    let seconds = value.as_second() - i64::from(nanos < 0);
    let nanos = nanos.rem_euclid(1_000_000_000).unsigned_abs();
    crate::DateTime::new(seconds, nanos, offset)
}

impl TryFrom<&Zoned> for crate::DateTime {
    type Error = DateTimeError;

    fn try_from(value: &Zoned) -> Result<Self, Self::Error> {
        with_offset(value.timestamp(), value.offset().seconds())
    }
}

impl TryFrom<crate::DateTime> for Timestamp {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        i32::try_from(value.subsec_nanos())
            .ok()
            .and_then(|nanos| Self::new(value.unix_seconds(), nanos).ok())
            .ok_or(DateTimeError::OutOfRange)
    }
}

/// In a time zone that has the offset at all times.
impl TryFrom<crate::DateTime> for Zoned {
    type Error = DateTimeError;

    fn try_from(value: crate::DateTime) -> Result<Self, Self::Error> {
        let offset =
            Offset::from_seconds(value.offset_seconds()).map_err(|_| DateTimeError::Offset)?;
        Ok(Timestamp::try_from(value)?.to_zoned(TimeZone::fixed(offset)))
    }
}

native_scalar!(Timestamp as crate::DateTime);

impl ScalarType for Timestamp {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_as::<crate::DateTime, _>(value)
    }

    fn write_json(&self, out: &mut JsonWriter) {
        match crate::DateTime::try_from(*self) {
            Ok(_) => out.display(self),
            Err(_) => out.null(),
        }
    }

    checked_short!(
        JiffTimestamp(Timestamp),
        DateTimeError,
        |value| crate::DateTime::try_from(value).map(|_| value),
        Timestamp::to_string
    );
}

#[Scalar(
    internal,
    name = "ZonedDateTime",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc8536"
)]
impl ScalarType for Zoned {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(s.parse()?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        // The name of a time zone may be any text.
        let plain = |name: &str| {
            name.bytes()
                .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\\'))
        };
        if self.time_zone().iana_name().is_none_or(plain) {
            out.display(self);
        } else {
            out.string(&self.to_string());
        }
    }
}

/// If it is not negative.
impl TryFrom<SignedDuration> for crate::Duration {
    type Error = DurationError;

    fn try_from(value: SignedDuration) -> Result<Self, Self::Error> {
        value
            .try_into()
            .map(Self)
            .map_err(|_| DurationError::Negative)
    }
}

impl TryFrom<crate::Duration> for SignedDuration {
    type Error = DurationError;

    fn try_from(value: crate::Duration) -> Result<Self, Self::Error> {
        value.0.try_into().map_err(|_| DurationError::OutOfRange)
    }
}

signed_duration!(SignedDuration);

/// Reads ISO 8601, and not the other text that `jiff` has for a span.
static SPAN: SpanParser = SpanParser::new();

/// A span of time in years, months, weeks, days, hours, minutes and seconds, in
/// the format of ISO 8601, such as `P1Y2M10DT2H30M`. How long it is may depend
/// on when it starts. It may be negative: `-P1M`.
#[Scalar(
    internal,
    name = "Span",
    specified_by_url = "https://scalars.graphql.org/chillicream/duration.html"
)]
impl ScalarType for Span {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        match value {
            Value::String(s) => Ok(SPAN.parse_span(s)?),
            _ => Err(InputValueError::expected_type(value.clone())),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }

    fn write_json(&self, out: &mut JsonWriter) {
        out.display(self);
    }

    // It takes 64 bytes, and its text seldom more than 22.
    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Returned::view(match InlineText::of(&self) {
            Some(text) => View::short(ShortScalar::Text(text)),
            None => View::value(ScalarType::to_value(&self)),
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::{
        Span, Timestamp, ToSpan, Zoned,
        civil::{Date, Time},
    };

    use crate::{JsonWriter, ScalarType, Value};

    #[track_caller]
    fn written(value: &impl ScalarType, expected: &str) {
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        assert_eq!(out.finish(), Value::from(expected));
    }

    #[test]
    fn the_name_of_a_time_zone_is_escaped() {
        // A file of version 1 with one type of local time, UTC.
        let mut file = b"TZif".to_vec();
        file.extend([0; 16]);
        for count in [0_u32, 0, 0, 0, 1, 4] {
            file.extend(count.to_be_bytes());
        }
        file.extend([0, 0, 0, 0, 0, 0]);
        file.extend(b"UTC\0");
        let name = "a \"zone\"";
        let zone = jiff::tz::TimeZone::tzif(name, &file).unwrap();
        let value = Timestamp::UNIX_EPOCH.to_zoned(zone);
        written(&value, &format!("1970-01-01T00:00:00+00:00[{name}]"));
    }

    #[test]
    fn test_span_to_value() {
        let cases = [
            (40.days(), "P40D"),
            (1.year().days(1), "P1Y1D"),
            (3.days().hours(4).minutes(59), "P3DT4H59M"),
            (2.hours().minutes(30), "PT2H30M"),
            (1.month(), "P1M"),
            (1.week(), "P1W"),
            (1.week().days(4), "P1W4D"),
            (1.minute(), "PT1M"),
            (2.milliseconds().microseconds(100), "PT0.0021S"),
            (0.seconds(), "PT0S"),
            (
                1.year()
                    .months(1)
                    .days(1)
                    .hours(1)
                    .minutes(1)
                    .seconds(1)
                    .milliseconds(100),
                "P1Y1M1DT1H1M1.1S",
            ),
        ];

        for (value, expected) in cases {
            written(&value, expected);
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!("Unexpected Value type when formatting Span: {:?}", value);
            }
        }
    }

    #[test]
    fn test_span_parse() {
        let cases = [
            ("P40D", 40.days()),
            ("P1y1d", 1.year().days(1)),
            ("P3dT4h59m", 3.days().hours(4).minutes(59)),
            ("PT2H30M", 2.hours().minutes(30)),
            ("P1m", 1.month()),
            ("P1w", 1.week()),
            ("P1w4d", 1.week().days(4)),
            ("PT1m", 1.minute()),
            ("PT0.0021s", 2.milliseconds().microseconds(100)),
            ("PT0s", 0.seconds()),
            (
                "P1y1m1dT1h1m1.1s",
                1.year()
                    .months(1)
                    .days(1)
                    .hours(1)
                    .minutes(1)
                    .seconds(1)
                    .milliseconds(100),
            ),
        ];

        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <Span as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed.fieldwise(), expected.fieldwise());
        }
    }

    #[test]
    fn a_span_is_iso_8601() {
        for text in ["-PT15M", "P2Y3M1W4DT5H6M7.008S"] {
            let span = <Span as ScalarType>::parse(text.into()).unwrap();
            assert_eq!(span.to_value(), Value::from(text));
        }
        // `jiff` itself reads the first two.
        for text in ["1 year 2 months", "2h30m", "", "90", "01:00:00"] {
            assert!(<Span as ScalarType>::parse(text.into()).is_err(), "{text}");
        }
    }

    #[tokio::test]
    async fn a_span_of_any_length_is_returned() {
        use crate::{EmptyMutation, EmptySubscription, Object, Schema, value};

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn span(&self, of: Span) -> Span {
                of
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for text in [
            "PT0S",
            "P1Y2M10DT12H30M59.123S",
            "P1Y2M10DT12H30M59.1234S",
            "-P1999Y11M3W30DT23H59M59.999999999S",
        ] {
            let response = schema.execute(format!(r#"{{ span(of: "{text}") }}"#)).await;
            assert_eq!(response.data, value!({ "span": text }), "{response:?}");
        }
    }

    #[test]
    fn test_zoned_to_value() {
        let cases = [
            (
                "2022-01-12T04:00:19.12345+00:00[UTC]"
                    .parse::<Zoned>()
                    .unwrap(),
                "2022-01-12T04:00:19.12345+00:00[UTC]",
            ),
            (
                "2022-01-12T04:00:19.12345-05:00[America/New_York]"
                    .parse::<Zoned>()
                    .unwrap(),
                "2022-01-12T04:00:19.12345-05:00[America/New_York]",
            ),
        ];

        for (value, expected) in cases {
            written(&value, expected);
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!("Unexpected Value type when formatting Zoned: {:?}", value);
            }
        }
    }

    #[test]
    fn test_zoned_parse() {
        let cases = [
            (
                "2022-01-12T04:00:19.12345+00:00[UTC]",
                "2022-01-12T04:00:19.12345+00:00[UTC]"
                    .parse::<Zoned>()
                    .unwrap(),
            ),
            (
                "2022-01-12T04:00:19.12345-05:00[America/New_York]",
                "2022-01-12T04:00:19.12345-05:00[America/New_York]"
                    .parse::<Zoned>()
                    .unwrap(),
            ),
        ];

        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <Zoned as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn test_timestamp_to_value() {
        let cases = [
            (
                "2022-01-12T04:00:19.12345Z".parse::<Timestamp>().unwrap(),
                "2022-01-12T04:00:19.12345Z",
            ),
            (
                "2022-01-12T07:30:19Z".parse::<Timestamp>().unwrap(),
                "2022-01-12T07:30:19Z",
            ),
        ];
        for (value, expected) in cases {
            written(&value, expected);
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!(
                    "Unexpected Value type when formatting Timestamp: {:?}",
                    value
                );
            }
        }
    }

    #[test]
    fn test_timestamp_parse() {
        let cases = [
            (
                "2022-01-12T04:00:19.12345Z",
                "2022-01-12T04:00:19.12345Z".parse::<Timestamp>().unwrap(),
            ),
            (
                "2022-01-12T07:30:19Z",
                "2022-01-12T07:30:19Z".parse::<Timestamp>().unwrap(),
            ),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <Timestamp as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn test_date_to_value() {
        let cases = [
            ("2022-01-12".parse::<Date>().unwrap(), "2022-01-12"),
            ("2023-12-31".parse::<Date>().unwrap(), "2023-12-31"),
        ];
        for (value, expected) in cases {
            written(&value, expected);
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!("Unexpected Value type when formatting Date: {:?}", value);
            }
        }
    }

    #[test]
    fn test_time_to_value() {
        let cases = [
            ("04:00:19.12345".parse::<Time>().unwrap(), "04:00:19.12345"),
            ("07:30:19".parse::<Time>().unwrap(), "07:30:19"),
        ];
        for (value, expected) in cases {
            written(&value, expected);
            let value = value.to_value();

            if let Value::String(s) = value {
                assert_eq!(s, expected);
            } else {
                panic!("Unexpected Value type when formatting Time: {:?}", value);
            }
        }
    }

    #[test]
    fn test_time_parse() {
        let cases = [
            ("04:00:19.12345", "04:00:19.12345".parse::<Time>().unwrap()),
            ("07:30:19", "07:30:19".parse::<Time>().unwrap()),
        ];
        for (value, expected) in cases {
            let value = Value::String(value.to_string());
            let parsed = <Time as ScalarType>::parse(value).unwrap();
            assert_eq!(parsed, expected);
        }
    }
}
