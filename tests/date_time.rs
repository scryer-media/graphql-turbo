// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalar `DateTime`: RFC 3339 both ways, as its specification has it.

#![cfg(feature = "resolvers")]

use std::{
    collections::HashSet,
    hash::{BuildHasher, RandomState},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use graphql_turbo::{DateTimeError as E, *};

fn read(text: &str) -> DateTime {
    DateTime::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

#[test]
fn the_examples_of_the_format_are_read() {
    // Section 5.8 of RFC 3339.
    for (text, seconds, nanos, offset, written) in [
        (
            "1985-04-12T23:20:50.52Z",
            482_196_050,
            520_000_000,
            0,
            "1985-04-12T23:20:50.520Z",
        ),
        (
            "1996-12-19T16:39:57-08:00",
            851_042_397,
            0,
            -8 * 3600,
            "1996-12-19T16:39:57-08:00",
        ),
        (
            "1937-01-01T12:00:27.87+00:20",
            -1_041_337_173,
            870_000_000,
            20 * 60,
            "1937-01-01T12:00:27.870+00:20",
        ),
    ] {
        let value = read(text);
        assert_eq!(value.unix_seconds(), seconds, "{text}");
        assert_eq!(value.subsec_nanos(), nanos, "{text}");
        assert_eq!(value.offset_seconds(), offset, "{text}");
        assert_eq!(value.to_string(), written);
    }
    assert_eq!(
        read("1996-12-19T16:39:57-08:00"),
        read("1996-12-20T00:39:57Z")
    );
    // Its two leap seconds.
    for text in ["1990-12-31T23:59:60Z", "1990-12-31T15:59:60-08:00"] {
        assert_eq!(DateTime::parse(text), Err(E::LeapSecond), "{text}");
    }
}

#[test]
fn there_is_one_way_to_write_a_date() {
    for (text, written) in [
        // Those of the scalar's specification.
        ("2023-12-24T15:30:00Z", "2023-12-24T15:30:00Z"),
        ("2023-12-24t15:30:00z", "2023-12-24T15:30:00Z"),
        ("2023-12-24T15:30:00+00:00", "2023-12-24T15:30:00Z"),
        ("2023-12-24T15:30:00-05:00", "2023-12-24T15:30:00-05:00"),
        ("2023-12-24T15:30:00.123Z", "2023-12-24T15:30:00.123Z"),
        (
            "2023-12-24T15:30:00.123456789+01:00",
            "2023-12-24T15:30:00.123456789+01:00",
        ),
        ("2023-12-24T15:30:00-00:00", "2023-12-24T15:30:00Z"),
        ("2023-12-24T15:30:00.000Z", "2023-12-24T15:30:00Z"),
        ("2023-12-24T15:30:00.1Z", "2023-12-24T15:30:00.100Z"),
        ("2023-12-24T15:30:00.1234Z", "2023-12-24T15:30:00.123400Z"),
        (
            "2023-12-24T15:30:00.0000001Z",
            "2023-12-24T15:30:00.000000100Z",
        ),
        ("0000-01-01T00:00:00Z", "0000-01-01T00:00:00Z"),
        (
            "0000-01-01T00:00:00.000000001+23:59",
            "0000-01-01T00:00:00.000000001+23:59",
        ),
        (
            "9999-12-31T23:59:59.999999999-23:59",
            "9999-12-31T23:59:59.999999999-23:59",
        ),
        ("2000-02-29T00:00:00Z", "2000-02-29T00:00:00Z"),
        ("0000-02-29T00:00:00Z", "0000-02-29T00:00:00Z"),
    ] {
        let value = read(text);
        assert_eq!(value.to_string(), written, "{text}");
        assert_eq!(read(written).offset_seconds(), value.offset_seconds());
        assert_eq!(read(written), value);
        assert_eq!(to_value(value).unwrap(), Value::from(written));
        assert_eq!(from_value::<DateTime>(Value::from(text)).unwrap(), value);
        let mut out = JsonWriter::default();
        ScalarType::write_json(&value, &mut out);
        assert_eq!(out.finish(), Value::from(written));
    }
}

#[test]
fn what_is_no_date_is_refused() {
    for (text, err) in [
        ("", E::Format),
        ("2023-12-24", E::Format),
        ("15:30:00Z", E::Format),
        ("2023-12-24 15:30:00Z", E::Format),
        ("2023-12-24_15:30:00Z", E::Format),
        ("2023-12-24T15:30Z", E::Format),
        ("2023-1-24T15:30:000Z", E::Format),
        ("+023-12-24T15:30:00Z", E::Format),
        ("12023-12-24T15:30:00Z", E::Format),
        ("20231224T153000Z", E::Format),
        ("2023-12-2\u{e4}T15:30:00Z", E::Format),
        (" 2023-12-24T15:30:00Z", E::Format),
        ("2023-00-01T00:00:00Z", E::Month),
        ("2023-13-01T00:00:00Z", E::Month),
        ("2023-12-00T00:00:00Z", E::Day),
        ("2023-12-32T00:00:00Z", E::Day),
        ("2023-04-31T00:00:00Z", E::Day),
        ("2023-02-29T15:30:00Z", E::Day),
        ("1900-02-29T15:30:00Z", E::Day),
        ("2024-02-30T15:30:00Z", E::Day),
        ("2023-12-24T24:00:00Z", E::Hour),
        ("2023-12-24T15:60:00Z", E::Minute),
        ("2023-12-24T15:30:61Z", E::Second),
        ("2023-12-24T15:30:60Z", E::LeapSecond),
        ("2023-12-24T15:30:00.Z", E::EmptyFraction),
        ("2023-12-24T15:30:00.1234567890Z", E::LongFraction),
        ("2023-12-24T15:30:00", E::MissingOffset),
        ("2023-12-24T15:30:00.5", E::MissingOffset),
        ("2023-12-24T15:30:00 UTC", E::Offset),
        ("2023-12-24T15:30:00 Z", E::Offset),
        ("2023-12-24T15:30:00Z ", E::Offset),
        ("2023-12-24T15:30:00,5Z", E::Offset),
        ("2023-12-24T15:30:00+24:00", E::Offset),
        ("2023-12-24T15:30:00+25:00", E::Offset),
        ("2023-12-24T15:30:00+01:60", E::Offset),
        ("2023-12-24T15:30:00+01", E::Offset),
        ("2023-12-24T15:30:00+0100", E::Offset),
        ("2023-12-24T15:30:00+01:00:00", E::Offset),
        ("2023-12-24T15:30:00Z[UTC]", E::Offset),
    ] {
        assert_eq!(DateTime::parse(text), Err(err), "{text}");
        assert_eq!(text.parse::<DateTime>(), Err(err), "{text}");
        assert!(from_value::<DateTime>(Value::from(text)).is_err(), "{text}");
    }
}

#[test]
fn a_date_is_made_of_numbers() {
    let first = read("0000-01-01T00:00:00Z").unix_seconds();
    let last = read("9999-12-31T23:59:59Z").unix_seconds();
    let make = DateTime::from_unix;
    assert_eq!(make(0, 0).unwrap().to_string(), "1970-01-01T00:00:00Z");
    assert_eq!(
        make(-1, 999_999_999).unwrap().to_string(),
        "1969-12-31T23:59:59.999999999Z"
    );
    assert_eq!(make(first, 0).unwrap().to_string(), "0000-01-01T00:00:00Z");
    assert_eq!(make(last, 0).unwrap().to_string(), "9999-12-31T23:59:59Z");
    for (seconds, nanos, err) in [
        (first - 1, 0, E::OutOfRange),
        (last + 1, 0, E::OutOfRange),
        (i64::MIN, 0, E::OutOfRange),
        (i64::MAX, 0, E::OutOfRange),
        (0, 1_000_000_000, E::Nanoseconds),
        (0, u32::MAX, E::Nanoseconds),
    ] {
        assert_eq!(make(seconds, nanos), Err(err));
    }

    let noon = read("2024-01-01T12:00:00Z");
    let east = noon.with_offset(19_800).unwrap();
    assert_eq!(east.to_string(), "2024-01-01T17:30:00+05:30");
    for offset in [1, -59, 86_400, -86_400, i32::MAX, i32::MIN] {
        assert_eq!(noon.with_offset(offset), Err(E::Offset), "{offset}");
    }
    assert_eq!(make(last, 0).unwrap().with_offset(60), Err(E::OutOfRange));
    assert_eq!(make(first, 0).unwrap().with_offset(-60), Err(E::OutOfRange));

    // The instant counts, and the offset does not.
    let hasher = RandomState::new();
    assert_eq!(noon, east);
    assert_eq!(hasher.hash_one(noon), hasher.hash_one(east));
    assert_eq!(HashSet::from([noon, east]).len(), 1);
    assert!(read("2024-01-01T12:00:00Z") < read("2024-01-01T12:00:00.001+00:00"));
    assert!(read("2024-01-01T12:00:00+01:00") < read("2024-01-01T11:30:00Z"));
}

#[test]
fn a_date_is_a_time_of_the_system() {
    for (time, expected) in [
        (UNIX_EPOCH, "1970-01-01T00:00:00Z"),
        (
            UNIX_EPOCH + Duration::new(951_782_400, 500_000_000),
            "2000-02-29T00:00:00.500Z",
        ),
        (
            UNIX_EPOCH - Duration::from_millis(250),
            "1969-12-31T23:59:59.750Z",
        ),
        (UNIX_EPOCH - Duration::from_secs(1), "1969-12-31T23:59:59Z"),
        // The last second of a year and the first of the next, and the days after
        // February in a leap year and in a century that is none.
        (
            UNIX_EPOCH + Duration::from_secs(1_735_689_599),
            "2024-12-31T23:59:59Z",
        ),
        (
            UNIX_EPOCH + Duration::from_secs(1_735_689_600),
            "2025-01-01T00:00:00Z",
        ),
        (
            UNIX_EPOCH + Duration::from_secs(1_709_251_200),
            "2024-03-01T00:00:00Z",
        ),
        (
            UNIX_EPOCH + Duration::from_secs(4_107_542_400),
            "2100-03-01T00:00:00Z",
        ),
    ] {
        let value = DateTime::try_from(time).unwrap();
        assert_eq!(value.to_string(), expected);
        assert_eq!(SystemTime::try_from(value), Ok(time));
    }
    let far = UNIX_EPOCH + Duration::from_secs(400_000_000_000);
    assert_eq!(DateTime::try_from(far), Err(E::OutOfRange));
}

struct Query;

#[Object]
impl Query {
    /// The same date.
    async fn echo(&self, at: DateTime) -> DateTime {
        at
    }

    async fn dates(&self, at: Vec<Option<DateTime>>) -> Vec<Option<DateTime>> {
        at
    }
}

const SCALAR: &str = "scalar DateTime @specifiedBy(url: \
                      \"https://scalars.graphql.org/chillicream/date-time.html\")";

#[tokio::test]
async fn a_schema_takes_and_gives_dates() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("scalar DateTime").count(), 1, "{sdl}");
    assert!(sdl.contains(SCALAR), "{sdl}");
    assert!(sdl.contains("echo(at: DateTime!): DateTime!"), "{sdl}");

    let query = r#"query($at: DateTime!) {
        a: echo(at: $at) b: echo(at: "2024-02-29t12:00:00-00:00")
        dates(at: ["2024-02-29T12:00:00.5+01:00", null])
    }"#;
    let request = Request::new(query).variables(Variables::from_value(
        value!({"at": "2024-02-29T12:00:00.25+00:00"}),
    ));
    let response = schema.execute(request).await;
    assert!(response.is_ok(), "{response:?}");
    assert_eq!(
        response.data,
        value!({
            "a": "2024-02-29T12:00:00.250Z",
            "b": "2024-02-29T12:00:00Z",
            "dates": ["2024-02-29T12:00:00.500+01:00", null],
        })
    );

    let response = schema
        .execute(r#"{ echo(at: "2024-02-29T12:00:00") }"#)
        .await;
    assert_eq!(response.errors[0].sent_code(), Some("BAD_USER_INPUT"));
    assert_eq!(
        response.errors[0].message,
        "Invalid value for argument \"at\", expected type \"DateTime\": no offset from UTC in \"2024-02-29T12:00:00\", expected \
         a date and time with an offset from UTC, such as 2024-02-29T12:30:00Z"
    );
    // What is echoed has a bound.
    let long = format!(r#"{{ echo(at: "{}") }}"#, "9".repeat(10_000));
    assert!(schema.execute(long).await.errors[0].message.len() < 500);

    for at in ["0", "1.5", "true", "[]", "{}", "NOW", "null"] {
        let response = schema.execute(format!("{{ echo(at: {at}) }}")).await;
        assert!(response.is_err(), "{at}: {response:?}");
        assert_eq!(response.errors[0].sent_code(), Some("BAD_USER_INPUT"));
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_the_scalar() {
    use graphql_turbo::dynamic::*;

    let field = |name: &str, text: Option<&'static str>| {
        Field::new(name, TypeRef::named(TypeRef::DATE_TIME), move |ctx| {
            FieldFuture::new(async move {
                Ok(Some(match text {
                    Some(text) => Value::from(text),
                    None => ctx.args.try_get("at")?.deserialize::<DateTime>()?.into(),
                }))
            })
        })
        .argument(InputValue::new("at", TypeRef::named(TypeRef::DATE_TIME)))
    };
    let query = Object::new("Query")
        .field(field("echo", None))
        .field(field("wrong", Some("yesterday")));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("scalar DateTime").count(), 1, "{sdl}");
    assert!(sdl.contains(SCALAR), "{sdl}");

    let response = schema
        .execute(r#"{ echo(at: "2024-02-29t12:00:00+00:00") }"#)
        .await;
    assert_eq!(
        response.data,
        value!({"echo": "2024-02-29T12:00:00Z"}),
        "{response:?}"
    );
    let response = schema.execute(r#"{ echo(at: "2024-02-29") }"#).await;
    assert!(response.is_err());
    assert_eq!(schema.execute("{ wrong }").await.errors.len(), 1);

    // One that does not refer to it has none, and one of its own is kept.
    let other = |ty: &str| {
        Object::new("Query").field(Field::new("a", TypeRef::named(ty), |_| {
            FieldFuture::new(async { Ok(None::<Value>) })
        }))
    };
    let schema = Schema::build("Query", None, None).register(other("Int"));
    assert!(!schema.finish().unwrap().sdl().contains("DateTime"));
    let schema = Schema::build("Query", None, None)
        .register(other("DateTime"))
        .register(Scalar::new("DateTime"));
    let sdl = schema.finish().unwrap().sdl();
    assert!(sdl.contains("scalar DateTime\n"), "{sdl}");
}

#[cfg(feature = "chrono")]
mod with_chrono {
    use chrono::{FixedOffset, Local, SecondsFormat, TimeZone, Utc};

    use super::*;

    struct Both;

    #[Object]
    impl Both {
        async fn native(&self, at: DateTime) -> DateTime {
            at
        }

        async fn utc(&self, at: chrono::DateTime<Utc>) -> chrono::DateTime<Utc> {
            at
        }

        async fn fixed(&self, at: chrono::DateTime<FixedOffset>) -> chrono::DateTime<FixedOffset> {
            at
        }

        async fn local(&self, at: chrono::DateTime<Local>) -> bool {
            at.timestamp() == 0
        }
    }

    #[tokio::test]
    async fn they_are_one_scalar() {
        let schema = Schema::new(Both, EmptyMutation, EmptySubscription).unwrap();
        let sdl = schema.sdl();
        assert_eq!(sdl.matches("scalar DateTime").count(), 1, "{sdl}");
        assert!(sdl.contains(SCALAR), "{sdl}");
        let query = r#"{
            native(at: "1970-01-01T01:00:00+01:00") utc(at: "1970-01-01T01:00:00+01:00")
            fixed(at: "1970-01-01T01:00:00+01:00") local(at: "1970-01-01T01:00:00+01:00")
        }"#;
        assert_eq!(
            schema.execute(query).await.into_result().unwrap().data,
            value!({
                "native": "1970-01-01T01:00:00+01:00",
                "utc": "1970-01-01T00:00:00Z",
                "fixed": "1970-01-01T01:00:00+01:00",
                "local": true,
            })
        );
        for field in ["native", "utc", "fixed", "local"] {
            let query = format!(r#"{{ {field}(at: "1970-01-01 01:00:00Z") }}"#);
            assert!(schema.execute(query).await.is_err(), "{field}");
        }
    }

    /// `chrono` reads what is written and has the same numbers, for dates all
    /// over the range.
    #[test]
    fn chrono_agrees() {
        let first = read("0000-01-03T00:00:00Z").unix_seconds();
        let last = read("9999-12-29T00:00:00Z").unix_seconds();
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        for _ in 0..20_000 {
            let seconds = first + next((last - first) as u64) as i64;
            let nanos = match next(4) {
                0 => 0,
                1 => next(1000) as u32 * 1_000_000,
                2 => next(1_000_000) as u32 * 1000,
                _ => next(1_000_000_000) as u32,
            };
            let offset = (next(2 * 1439 + 1) as i32 - 1439) * 60;
            let value = DateTime::from_unix(seconds, nanos)
                .and_then(|value| value.with_offset(offset))
                .unwrap();
            let theirs = FixedOffset::east_opt(offset)
                .unwrap()
                .timestamp_opt(seconds, nanos)
                .unwrap();
            assert_eq!(
                value.to_string(),
                theirs.to_rfc3339_opts(SecondsFormat::AutoSi, true)
            );
            let back = read(&value.to_string());
            assert_eq!((back, back.offset_seconds()), (value, offset));
            assert_eq!(DateTime::try_from(theirs), Ok(value));
            assert_eq!(chrono::DateTime::<FixedOffset>::try_from(value), Ok(theirs));
        }
    }

    #[test]
    fn what_the_scalar_lacks_is_refused() {
        let leap: chrono::DateTime<Utc> = "2016-12-31T23:59:60Z".parse().unwrap();
        assert_eq!(DateTime::try_from(leap), Err(E::LeapSecond));
        let far: chrono::DateTime<Utc> = "+10000-01-01T00:00:00Z".parse().unwrap();
        assert_eq!(DateTime::try_from(far), Err(E::OutOfRange));
        let odd = FixedOffset::east_opt(30).unwrap().timestamp_opt(0, 0);
        assert_eq!(DateTime::try_from(odd.unwrap()), Err(E::Offset));
    }
}

#[cfg(feature = "time")]
#[test]
fn time_agrees() {
    for text in [
        "0000-01-01T00:00:00Z",
        "1969-12-31T23:59:59.750Z",
        "2024-02-29T12:00:00.000000001+05:30",
        "9999-12-31T23:59:59.999999999Z",
    ] {
        let value = read(text);
        let theirs = time::OffsetDateTime::try_from(value).unwrap();
        assert_eq!(theirs.unix_timestamp(), value.unix_seconds());
        assert_eq!(DateTime::try_from(theirs).unwrap().to_string(), text);
    }
}

#[cfg(feature = "jiff")]
#[test]
fn jiff_agrees() {
    for text in [
        "0000-01-01T00:00:00Z",
        "1969-12-31T23:59:59.750Z",
        "2024-02-29T12:00:00.000000001Z",
        "2024-02-29T12:00:00+05:30",
    ] {
        let value = read(text);
        let theirs = jiff::Timestamp::try_from(value).unwrap();
        assert_eq!(
            theirs.as_nanosecond().rem_euclid(1_000_000_000),
            value.subsec_nanos().into()
        );
        assert_eq!(DateTime::try_from(theirs), Ok(value));
        let zoned = jiff::ZonedDateTime::try_from(value).unwrap();
        assert_eq!(DateTime::try_from(&zoned).unwrap().to_string(), text);
    }
    let last = read("9999-12-31T23:59:59Z");
    assert_eq!(jiff::Timestamp::try_from(last), Err(E::OutOfRange));
}
