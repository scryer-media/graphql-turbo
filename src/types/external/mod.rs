// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Implementations of `Type`, `ScalarType`, etc on external types.

mod bool;
#[cfg(feature = "bytes")]
mod bytes;
mod char;
mod cow;
mod floats;
mod integers;
mod ip;
mod json_object;
mod list;
mod non_zero_integers;
mod optional;
mod string;

#[cfg(feature = "chrono-tz")]
mod chrono_tz;
#[cfg(feature = "chrono")]
mod datetime;
#[cfg(feature = "decimal")]
mod decimal;
#[cfg(feature = "chrono-duration")]
mod duration;
#[cfg(feature = "jiff")]
mod jiff;
#[cfg(feature = "chrono")]
mod naive_time;
#[cfg(feature = "secrecy")]
mod secrecy;
#[cfg(feature = "time")]
mod time_date;
#[cfg(feature = "time")]
mod time_offset_date_time;
#[cfg(feature = "time")]
mod time_primitive_date_time;
#[cfg(feature = "url")]
mod url;
#[cfg(feature = "uuid")]
mod uuid;

#[cfg(feature = "dynamic-schema")]
pub(crate) use integers::not_within;
pub(crate) use integers::{As, Bounds, check_whole, parse_whole, plain_whole};

/// Text that a format may have failed to make, which is an error at the field.
#[cfg(feature = "time")]
fn text_view<E: Into<crate::Error>>(
    text: Result<String, E>,
) -> crate::resolver_utils::View<'static> {
    match text {
        Ok(text) => crate::resolver_utils::View::value(crate::Value::String(text)),
        Err(err) => crate::resolver_utils::View::error(err.into()),
    }
}

#[cfg(all(test, feature = "time", feature = "resolvers"))]
mod time_tests {
    use time::{Date, OffsetDateTime, PrimitiveDateTime, UtcOffset, macros::date};

    use crate::*;

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn date(&self) -> Option<Date> {
            Some(date!(2024 - 02 - 29))
        }

        async fn old(&self) -> Option<OffsetDateTime> {
            Some(date!(-1 - 01 - 01).midnight().assume_utc())
        }

        async fn last(&self) -> OffsetDateTime {
            let west = UtcOffset::from_hms(-1, 0, 0).unwrap_or(UtcOffset::UTC);
            PrimitiveDateTime::MAX.assume_offset(west)
        }
    }

    #[tokio::test]
    async fn what_has_no_text_is_an_error_at_its_field() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let response = schema.execute("{ date old }").await;
        assert_eq!(response.data, value!({ "date": "2024-02-29", "old": null }));
        assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
        assert_eq!(
            response.errors[0].path(),
            [PathSegment::Field("old".into())]
        );
        assert_eq!(response.errors[0].locations(), [Pos { line: 1, column: 8 }]);

        let response = schema.execute("{ last }").await;
        assert_eq!(response.data, Value::Null);
        assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    }

    /// The text that the crate `time` makes, for all that go another way.
    #[test]
    fn a_time_is_written_as_its_value() {
        fn check(value: impl ScalarType) {
            let expected = value.to_value();
            assert_ne!(expected, Value::Null);
            let mut out = JsonWriter::default();
            value.write_json(&mut out);
            assert_eq!(out.finish(), expected);
        }
        for date in [
            date!(0000 - 01 - 01),
            date!(2024 - 02 - 29),
            date!(9999 - 12 - 31),
        ] {
            check(date);
            for nanos in [0, 1, 10, 120_000_000, 123_456_789, 999_999_999, 5_000] {
                let Ok(time) = date.with_hms_nano(1, 2, 59, nanos) else {
                    panic!("no time");
                };
                check(time);
                check(time.assume_utc());
                check(
                    time.assume_offset(UtcOffset::from_hms(-3, -30, 0).unwrap_or(UtcOffset::UTC)),
                );
            }
        }
        check(date!(-0044 - 03 - 15).midnight());
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use crate::{JsonWriter, ScalarType, Value};

    /// Both ways to write a scalar give the same.
    #[track_caller]
    fn check(value: &impl ScalarType, expected: impl Into<Value>) {
        let expected = expected.into();
        assert_eq!(value.to_value(), expected);
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        assert_eq!(out.finish(), expected);
    }

    #[test]
    fn scalars_are_written_as_their_value() {
        check(&i64::MIN, i64::MIN);
        check(&i64::MAX, i64::MAX);
        check(&0_i64, 0);
        check(&u64::MAX, u64::MAX);
        check(&'"', "\"");
        check(&'\u{1f600}', "\u{1f600}");
        check(&std::net::IpAddr::from([127, 0, 0, 1]), "127.0.0.1");
        check(&std::net::IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]), "::1");
        #[cfg(feature = "decimal")]
        check(&rust_decimal::Decimal::new(-1050, 2), "-10.50");
        #[cfg(feature = "url")]
        check(
            &url::Url::parse("https://example.com/a?b=%22c%22#\u{e4}").unwrap(),
            "https://example.com/a?b=%22c%22#%C3%A4",
        );
        #[cfg(feature = "chrono-tz")]
        check(&chrono_tz::Europe::Vienna, "Europe/Vienna");
    }
}
