// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalars `Date` and `LocalTime`: the parts of an RFC 3339 date and time.

#![cfg(feature = "resolvers")]

use graphql_turbo::{DateError as D, LocalTimeError as T, *};

fn date(text: &str) -> Date {
    Date::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

fn time(text: &str) -> LocalTime {
    LocalTime::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

#[test]
fn a_date_is_written_as_it_is_read() {
    for (text, year, month, day) in [
        // Those of the scalar's specification.
        ("2023-12-24", 2023, 12, 24),
        ("2000-02-29", 2000, 2, 29),
        ("0000-01-01", 0, 1, 1),
        ("0000-02-29", 0, 2, 29),
        ("9999-12-31", 9999, 12, 31),
    ] {
        let value = date(text);
        assert_eq!(
            (value.year(), value.month(), value.day()),
            (year, month, day)
        );
        assert_eq!(Date::new(year, month, day), Ok(value));
        assert_eq!(value.to_string(), text);
        assert_eq!(text.parse(), Ok(value));
        assert_eq!(to_value(value).unwrap(), Value::from(text));
        assert_eq!(from_value::<Date>(Value::from(text)).unwrap(), value);
    }
    assert!(date("2023-12-24") < date("2024-01-01"));
}

#[test]
fn what_is_no_date_is_refused() {
    for (text, err) in [
        ("2023-12-24T15:30:00", D::Format),
        ("2023-12-24T15:30:00Z", D::Format),
        ("2023-2-5", D::Format),
        ("23-12-24", D::Format),
        ("2023/12/24", D::Format),
        ("20231224", D::Format),
        ("+10000-01-01", D::Format),
        ("-001-01-01", D::Format),
        ("2023-12-24 ", D::Format),
        ("2023-12-2\u{e4}", D::Format),
        ("", D::Format),
        ("2023-13-01", D::Month),
        ("2023-00-01", D::Month),
        ("2023-12-32", D::Day),
        ("2023-12-00", D::Day),
        ("2023-02-30", D::Day),
        ("2001-02-29", D::Day),
        ("1900-02-29", D::Day),
    ] {
        assert_eq!(Date::parse(text), Err(err), "{text}");
    }
    assert_eq!(Date::new(10_000, 1, 1), Err(D::OutOfRange));
}

#[test]
fn the_date_of_an_instant_is_that_of_utc() {
    let of = |text: &str| Date::try_from(DateTime::parse(text).unwrap());
    // The example of the scalar's specification.
    assert_eq!(of("2023-12-24T23:00:00-05:00"), Ok(date("2023-12-25")));
    assert_eq!(of("1970-01-01T00:59:59+01:00"), Ok(date("1969-12-31")));
    assert_eq!(of("0000-01-01T00:00:00Z"), Ok(date("0000-01-01")));
    assert_eq!(of("9999-12-31T23:59:59Z"), Ok(date("9999-12-31")));
    assert_eq!(of("0000-01-01T00:00:00+00:01"), Err(D::OutOfRange));
    assert_eq!(of("9999-12-31T23:59:59-00:01"), Err(D::OutOfRange));
}

#[test]
fn there_is_one_way_to_write_a_time() {
    for (text, written, parts) in [
        // Those of the scalar's specification.
        ("15:30:00", "15:30:00", (15, 30, 0, 0)),
        (
            "09:00:00.123456789",
            "09:00:00.123456789",
            (9, 0, 0, 123_456_789),
        ),
        ("00:00:00", "00:00:00", (0, 0, 0, 0)),
        ("23:59:59", "23:59:59", (23, 59, 59, 0)),
        ("23:59:59.5", "23:59:59.500", (23, 59, 59, 500_000_000)),
        ("23:59:59.123000", "23:59:59.123", (23, 59, 59, 123_000_000)),
        ("23:59:59.0", "23:59:59", (23, 59, 59, 0)),
    ] {
        let value = time(text);
        let (hour, minute, second, nanos) = parts;
        assert_eq!(LocalTime::new(hour, minute, second, nanos), Ok(value));
        assert_eq!((value.hour(), value.minute()), (hour, minute));
        assert_eq!((value.second(), value.subsec_nanos()), (second, nanos));
        assert_eq!(value.to_string(), written);
        assert_eq!(time(written), value);
        assert_eq!(to_value(value).unwrap(), Value::from(written));
        assert_eq!(from_value::<LocalTime>(Value::from(text)).unwrap(), value);
    }
    assert!(time("09:59:59.999999999") < time("10:00:00"));
}

#[test]
fn what_is_no_time_is_refused() {
    for (text, err) in [
        ("15:30:00Z", T::Trailing),
        ("15:30:00+00:00", T::Trailing),
        ("15:30:00 ", T::Trailing),
        ("15:30:00.5Z", T::Trailing),
        ("15:30:00,5", T::Trailing),
        ("2023-12-24T15:30:00", T::Format),
        ("15:30", T::Format),
        ("9:30:00", T::Format),
        ("", T::Format),
        ("24:00:00", T::Hour),
        ("15:60:00", T::Minute),
        ("15:30:61", T::Second),
        ("15:30:60", T::LeapSecond),
        ("15:30:00.", T::EmptyFraction),
        ("15:30:00.1234567890", T::LongFraction),
    ] {
        assert_eq!(LocalTime::parse(text), Err(err), "{text}");
    }
    assert_eq!(LocalTime::new(0, 0, 0, 1_000_000_000), Err(T::Nanoseconds));
}

/// All types of each scalar in one schema.
struct Query;

#[Object]
impl Query {
    async fn date(&self, value: Date) -> Date {
        value
    }

    async fn time(&self, value: LocalTime) -> LocalTime {
        value
    }

    #[cfg(feature = "chrono")]
    async fn chrono(&self, date: chrono::NaiveDate, time: chrono::NaiveTime) -> Vec<String> {
        assert_eq!(
            chrono::NaiveDate::try_from(Date::try_from(date).unwrap()),
            Ok(date)
        );
        assert_eq!(
            chrono::NaiveTime::try_from(LocalTime::try_from(time).unwrap()),
            Ok(time)
        );
        vec![date.to_string(), time.to_string()]
    }

    #[cfg(feature = "jiff")]
    async fn jiff(&self, date: jiff::civil::Date, time: jiff::civil::Time) -> Vec<String> {
        assert_eq!(
            jiff::civil::Date::try_from(Date::try_from(date).unwrap()),
            Ok(date)
        );
        assert_eq!(
            jiff::civil::Time::try_from(LocalTime::try_from(time).unwrap()),
            Ok(time)
        );
        vec![date.to_string(), time.to_string()]
    }

    #[cfg(feature = "time")]
    async fn time_crate(&self, date: time::Date) -> String {
        assert_eq!(
            time::Date::try_from(Date::try_from(date).unwrap()),
            Ok(date)
        );
        date.to_string()
    }
}

#[tokio::test]
async fn a_schema_has_each_scalar_once() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    for scalar in [
        "scalar Date @specifiedBy(url: \"https://scalars.graphql.org/chillicream/date.html\")",
        "scalar LocalTime @specifiedBy(url: \"https://scalars.graphql.org/chillicream/local-time.html\")",
    ] {
        assert_eq!(sdl.matches(scalar).count(), 1, "{sdl}");
    }

    let response = schema
        .execute(r#"{ date(value: "2000-12-24") time(value: "07:30:00.5") }"#)
        .await;
    let expected = value!({ "date": "2000-12-24", "time": "07:30:00.500" });
    assert_eq!(response.into_result().unwrap().data, expected);

    let mut fields = vec![
        r#"date(value: "2024-02-30")"#,
        r#"time(value: "15:30:00Z")"#,
    ];
    if cfg!(feature = "chrono") {
        fields.push(r#"chrono(date: "+10000-01-01", time: "07:30:00")"#);
        let query = r#"{ chrono(date: "0000-02-29", time: "07:30:00.000000001") }"#;
        let data = schema.execute(query).await.into_result().unwrap().data;
        assert_eq!(
            data,
            value!({ "chrono": ["0000-02-29", "07:30:00.000000001"] })
        );
    }
    if cfg!(feature = "jiff") {
        fields.push(r#"jiff(date: "2024-02-29", time: "23:59:60")"#);
        let query = r#"{ jiff(date: "9999-12-31", time: "23:59:59.5") }"#;
        let data = schema.execute(query).await.into_result().unwrap().data;
        assert_eq!(data, value!({ "jiff": ["9999-12-31", "23:59:59.5"] }));
    }
    if cfg!(feature = "time") {
        fields.push(r#"timeCrate(date: "2024-2-29")"#);
        let query = r#"{ timeCrate(date: "2024-02-29") }"#;
        let data = schema.execute(query).await.into_result().unwrap().data;
        assert_eq!(data, value!({ "timeCrate": "2024-02-29" }));
    }
    for field in fields {
        let response = schema.execute(format!("{{ {field} }}")).await;
        assert_eq!(response.errors.len(), 1, "{field}");
        assert_eq!(
            response.errors[0].code,
            Some(ErrorCode::BadUserInput),
            "{field}"
        );
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_them() {
    use graphql_turbo::dynamic::*;

    let field = |name: &str, ty: &'static str| {
        Field::new(name, TypeRef::named_nn(ty), |ctx| {
            FieldFuture::new(async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) })
        })
        .argument(InputValue::new("value", TypeRef::named_nn(ty)))
    };
    let query = Object::new("Query")
        .field(field("date", TypeRef::DATE))
        .field(field("time", TypeRef::LOCAL_TIME));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    let response = schema
        .execute(r#"{ date(value: "2024-02-29") time(value: "07:30:00") }"#)
        .await;
    assert!(response.is_ok(), "{:?}", response.errors);
    for query in [
        r#"{ date(value: "2023-02-29") }"#,
        r#"{ time(value: "07:30") }"#,
    ] {
        assert!(schema.execute(query).await.is_err(), "{query}");
    }
}

/// What the pages that the scalars cite have no text for.
#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
#[tokio::test]
async fn a_date_or_time_that_the_scalar_does_not_have_is_an_error() {
    #[derive(Default)]
    struct Chrono;

    #[cfg(feature = "chrono")]
    #[Object]
    impl Chrono {
        async fn years(&self) -> Vec<Option<chrono::NaiveDate>> {
            [-1, 0, 9999, 10_000]
                .map(|year| chrono::NaiveDate::from_ymd_opt(year, 1, 2))
                .into()
        }

        async fn far(&self) -> Option<chrono::NaiveDate> {
            chrono::NaiveDate::from_ymd_opt(10_000, 1, 1)
        }

        async fn leap(&self) -> Option<chrono::NaiveTime> {
            chrono::NaiveTime::from_hms_nano_opt(23, 59, 59, 1_500_000_000)
        }

        async fn leap_instant(&self) -> Option<chrono::DateTime<chrono::Utc>> {
            "2016-12-31T23:59:60.5Z".parse().ok()
        }

        async fn far_instant(&self) -> Option<chrono::DateTime<chrono::FixedOffset>> {
            "+10000-01-01T00:00:00+02:00".parse().ok()
        }

        /// In the year 10000 in UTC, and not where it is.
        async fn near_instant(&self) -> Option<chrono::DateTime<chrono::FixedOffset>> {
            chrono::DateTime::parse_from_rfc3339("9999-12-31T23:30:00-02:00").ok()
        }
    }

    #[cfg(not(feature = "chrono"))]
    #[Object]
    impl Chrono {
        async fn unused(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct Jiff;

    #[cfg(feature = "jiff")]
    #[Object]
    impl Jiff {
        async fn long_ago(&self) -> Option<jiff::civil::Date> {
            Some(jiff::civil::date(-44, 3, 15))
        }

        async fn instant_long_ago(&self) -> Option<jiff::Timestamp> {
            Some(jiff::Timestamp::MIN)
        }

        async fn first(&self) -> Option<jiff::civil::Date> {
            Some(jiff::civil::date(0, 1, 1))
        }
    }

    #[cfg(not(feature = "jiff"))]
    #[Object]
    impl Jiff {
        async fn unused_too(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct Time;

    #[cfg(feature = "time")]
    #[Object]
    impl Time {
        async fn before(&self) -> Option<time::Date> {
            time::Date::from_calendar_date(-44, time::Month::March, 15).ok()
        }
    }

    #[cfg(not(feature = "time"))]
    #[Object]
    impl Time {
        async fn unused_as_well(&self) -> bool {
            true
        }
    }

    #[derive(MergedObject, Default)]
    struct Query(Chrono, Jiff, Time);

    let schema = Schema::new(Query::default(), EmptyMutation, EmptySubscription).unwrap();
    let mut wrong = Vec::new();
    let mut check = async |field: &str, expected: Value, errors: usize| {
        let response = schema.execute(format!("{{ {field} }}")).await;
        if response.errors.len() != errors || response.data != value!({ field: expected.clone() }) {
            wrong.push(format!("{field}: {response:?}"));
        }
    };
    if cfg!(feature = "chrono") {
        let years = value!([null, "0000-01-02", "9999-01-02", null]);
        check("years", years, 2).await;
        check("far", Value::Null, 1).await;
        check("leap", Value::Null, 1).await;
        check("leapInstant", Value::Null, 1).await;
        check("farInstant", Value::Null, 1).await;
        let near = "9999-12-31T23:30:00-02:00".into();
        check("nearInstant", near, 0).await;
    }
    if cfg!(feature = "jiff") {
        check("longAgo", Value::Null, 1).await;
        check("instantLongAgo", Value::Null, 1).await;
        check("first", "0000-01-01".into(), 0).await;
    }
    if cfg!(feature = "time") {
        check("before", Value::Null, 1).await;
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
