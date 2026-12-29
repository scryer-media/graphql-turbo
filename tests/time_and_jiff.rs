// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The types of `chrono`, `time` and `jiff` that stand for the same thing are the same
//! scalar: one name, one text, and the same arguments that are read or refused.

#![cfg(all(
    feature = "resolvers",
    any(feature = "chrono", feature = "jiff", feature = "time")
))]

use graphql_turbo::*;

/// What a schema with a field and an argument of the type does with a text. It has the
/// schema too.
async fn echo<T: InputType + OutputType + 'static>(texts: &[&str]) -> (String, Vec<Response>) {
    struct Query<T>(std::marker::PhantomData<fn() -> T>);

    #[Object]
    impl<T: InputType + OutputType + 'static> Query<T> {
        async fn echo(&self, value: T) -> Option<T> {
            Some(value)
        }
    }

    let query = Query::<T>(std::marker::PhantomData);
    let schema = Schema::new(query, EmptyMutation, EmptySubscription).unwrap();
    let mut responses = Vec::new();
    for text in texts {
        let request = Request::new(format!(
            "query($value: {}!) {{ echo(value: $value) }}",
            <T as InputType>::type_name()
        ));
        let variables = Variables::from_value(value!({ "value": (*text) }));
        responses.push(schema.execute(request.variables(variables)).await);
    }
    (schema.sdl(), responses)
}

/// Each text is read, and written as the other one, by a type of the scalar `name`.
async fn written<T: InputType + OutputType + 'static>(name: &str, texts: &[(&str, &str)]) {
    let rust = std::any::type_name::<T>();
    let read: Vec<&str> = texts.iter().map(|(text, _)| *text).collect();
    let (sdl, responses) = echo::<T>(&read).await;
    assert!(
        sdl.contains(&format!("echo(value: {name}!): {name}\n")),
        "{rust}: {sdl}"
    );
    for ((text, expected), response) in texts.iter().zip(responses) {
        assert!(response.is_ok(), "{rust}: {text}: {:?}", response.errors);
        assert_eq!(
            response.data,
            value!({ "echo": (*expected) }),
            "{rust}: {text}"
        );
    }
}

async fn refused<T: InputType + OutputType + 'static>(texts: &[&str]) {
    let rust = std::any::type_name::<T>();
    let (_, responses) = echo::<T>(texts).await;
    for (text, response) in texts.iter().zip(responses) {
        assert_eq!(response.errors.len(), 1, "{rust}: {text}: {response:?}");
        assert_eq!(
            response.errors[0].sent_code(),
            Some("BAD_USER_INPUT"),
            "{rust}: {text}"
        );
    }
}

/// Calls a function for each type whose feature is on.
macro_rules! each {
    ($($feature:literal: $ty:ty),* => $check:ident $args:tt) => {
        $(
            #[cfg(feature = $feature)]
            $check::<$ty>$args.await;
        )*
    };
}

/// Two types make the same schema.
#[cfg(any(
    all(feature = "chrono", any(feature = "time", feature = "jiff")),
    all(feature = "chrono-tz", feature = "jiff")
))]
macro_rules! same_schema {
    ($one:ty, $other:ty) => {
        assert_eq!(echo::<$one>(&[]).await.0, echo::<$other>(&[]).await.0);
    };
}

#[tokio::test]
async fn a_date() {
    let texts = [
        ("0000-01-01", "0000-01-01"),
        ("1969-12-31", "1969-12-31"),
        ("2024-02-29", "2024-02-29"),
        ("9999-12-31", "9999-12-31"),
    ];
    each!(
        "chrono": chrono::NaiveDate, "time": time::Date, "jiff": jiff::civil::Date
        => written("Date", &texts)
    );
    let texts = [
        "2023-02-29",
        "2024-13-01",
        "2024-2-29",
        "+10000-01-01",
        "-0044-03-15",
        "2024-02-29T00:00:00",
    ];
    each!(
        "chrono": chrono::NaiveDate, "time": time::Date, "jiff": jiff::civil::Date
        => refused(&texts)
    );
    #[cfg(all(feature = "chrono", feature = "time"))]
    same_schema!(chrono::NaiveDate, time::Date);
    #[cfg(all(feature = "chrono", feature = "jiff"))]
    same_schema!(chrono::NaiveDate, jiff::civil::Date);
}

/// `chrono` alone has a leap second, and it is an error for it too.
const NO_TIMES: [&str; 7] = [
    "23:59:60",
    "24:00:00",
    "12:60:00",
    "12:30",
    "12:30:00.",
    "12:30:00.1234567890",
    "12:30:00Z",
];

#[tokio::test]
async fn a_time_of_day() {
    let texts = [
        ("00:00:00", "00:00:00"),
        ("23:59:59", "23:59:59"),
        ("12:30:00.000", "12:30:00"),
        ("12:30:00.500", "12:30:00.500"),
        ("12:30:00.5", "12:30:00.500"),
        ("12:30:00.12345", "12:30:00.123450"),
        ("12:30:00.000000001", "12:30:00.000000001"),
        ("23:59:59.999999999", "23:59:59.999999999"),
    ];
    each!(
        "chrono": chrono::NaiveTime, "time": time::Time, "jiff": jiff::civil::Time
        => written("LocalTime", &texts)
    );
    each!(
        "chrono": chrono::NaiveTime, "time": time::Time, "jiff": jiff::civil::Time
        => refused(&NO_TIMES)
    );
    #[cfg(all(feature = "chrono", feature = "time"))]
    same_schema!(chrono::NaiveTime, time::Time);
    #[cfg(all(feature = "chrono", feature = "jiff"))]
    same_schema!(chrono::NaiveTime, jiff::civil::Time);
}

#[cfg(any(feature = "chrono", feature = "time"))]
#[tokio::test]
async fn a_date_time_keeps_its_offset() {
    let texts = [
        ("2024-02-29T12:30:00Z", "2024-02-29T12:30:00Z"),
        ("2024-02-29t12:30:00z", "2024-02-29T12:30:00Z"),
        ("2024-02-29T12:30:00+00:00", "2024-02-29T12:30:00Z"),
        ("2024-02-29T12:30:00-00:00", "2024-02-29T12:30:00Z"),
        ("2024-02-29T12:30:00+01:00", "2024-02-29T12:30:00+01:00"),
        (
            "2024-02-29T12:30:00.5-05:30",
            "2024-02-29T12:30:00.500-05:30",
        ),
        ("0000-01-01T00:00:00-23:59", "0000-01-01T00:00:00-23:59"),
        // It is another year in UTC.
        (
            "9999-12-31T23:59:59.999999999-23:59",
            "9999-12-31T23:59:59.999999999-23:59",
        ),
    ];
    each!(
        "chrono": chrono::DateTime<chrono::FixedOffset>, "time": time::OffsetDateTime
        => written("DateTime", &texts)
    );
    #[cfg(all(feature = "chrono", feature = "time"))]
    same_schema!(chrono::DateTime<chrono::FixedOffset>, time::OffsetDateTime);
}

#[tokio::test]
async fn a_date_time_in_utc() {
    let texts = [
        ("0000-01-01T00:00:00Z", "0000-01-01T00:00:00Z"),
        ("1969-12-31T23:59:59.999Z", "1969-12-31T23:59:59.999Z"),
        ("2024-02-29T12:30:00+01:00", "2024-02-29T11:30:00Z"),
        ("2024-02-29T12:30:00.000Z", "2024-02-29T12:30:00Z"),
        ("2024-02-29T12:30:00.500Z", "2024-02-29T12:30:00.500Z"),
        ("2024-02-29T12:30:00.12345Z", "2024-02-29T12:30:00.123450Z"),
        (
            "2024-02-29T12:30:00.000000001Z",
            "2024-02-29T12:30:00.000000001Z",
        ),
        ("9999-12-30T21:59:59Z", "9999-12-30T21:59:59Z"),
    ];
    each!(
        "chrono": chrono::DateTime<chrono::Utc>, "time": time::UtcDateTime,
        "time": time::Timestamp, "jiff": jiff::Timestamp
        => written("DateTime", &texts)
    );
    // That of `jiff` ends before the last day does, so that it has a date in each offset.
    each!(
        "chrono": chrono::DateTime<chrono::Utc>, "time": time::UtcDateTime,
        "time": time::Timestamp
        => written("DateTime", &[("9999-12-31T23:59:59Z", "9999-12-31T23:59:59Z")])
    );
    each!("jiff": jiff::Timestamp => refused(&["9999-12-31T23:59:59Z"]));
    #[cfg(all(feature = "chrono", feature = "time"))]
    {
        same_schema!(chrono::DateTime<chrono::Utc>, time::UtcDateTime);
        same_schema!(chrono::DateTime<chrono::Utc>, time::Timestamp);
    }
    #[cfg(all(feature = "chrono", feature = "jiff"))]
    same_schema!(chrono::DateTime<chrono::Utc>, jiff::Timestamp);
}

#[tokio::test]
async fn what_is_no_date_time() {
    let texts = [
        "2016-12-31T23:59:60Z",
        "2024-02-29T12:30:00",
        "2024-02-29 12:30:00Z",
        "2024-02-30T12:30:00Z",
        "2024-02-29T12:30:00.Z",
        "2024-02-29T12:30:00.1234567890Z",
        "2024-02-29T12:30:00+24:00",
        "2024-02-29T12:30:00+01:00[Europe/Vienna]",
        "+10000-01-01T00:00:00Z",
        "-0044-03-15T00:00:00Z",
    ];
    each!(
        "chrono": chrono::DateTime<chrono::Utc>,
        "chrono": chrono::DateTime<chrono::FixedOffset>,
        "time": time::UtcDateTime,
        "time": time::Timestamp,
        "time": time::OffsetDateTime,
        "jiff": jiff::Timestamp
        => refused(&texts)
    );
}

/// The scalar has no text for the seconds of an offset.
#[cfg(feature = "time")]
#[test]
fn an_offset_with_seconds_is_written_without_them() {
    let at = time::OffsetDateTime::UNIX_EPOCH;
    for (offset, expected) in [
        ((1, 2, 3), "1970-01-01T01:02:00+01:02"),
        ((-1, -2, -3), "1969-12-31T22:58:00-01:02"),
        ((0, 0, -59), "1970-01-01T00:00:00Z"),
    ] {
        let (hours, minutes, seconds) = offset;
        let offset = time::UtcOffset::from_hms(hours, minutes, seconds).unwrap();
        let value = at.to_offset(offset);
        assert_eq!(ScalarType::to_value(&value), Value::from(expected));
    }
}

#[tokio::test]
async fn a_date_and_time_without_an_offset() {
    let texts = [
        ("0000-01-01T00:00:00", "0000-01-01T00:00:00"),
        ("2024-02-29t12:30:00", "2024-02-29T12:30:00"),
        ("2024-02-29T12:30:00.0", "2024-02-29T12:30:00"),
        ("2024-02-29T12:30:00.5", "2024-02-29T12:30:00.500"),
        ("2024-02-29T12:30:00.12345", "2024-02-29T12:30:00.123450"),
        (
            "9999-12-31T23:59:59.999999999",
            "9999-12-31T23:59:59.999999999",
        ),
    ];
    each!(
        "chrono": chrono::NaiveDateTime, "time": time::PrimitiveDateTime,
        "jiff": jiff::civil::DateTime
        => written("LocalDateTime", &texts)
    );
    let texts = [
        "",
        "2024-02-29",
        "2024-02-29T",
        "2024-02-29 12:30:00",
        "2024-02-29T12:30",
        "2024-02-29T12:30:00Z",
        "2024-02-29T12:30:00+01:00",
        "2024-02-30T12:30:00",
        "2016-12-31T23:59:60",
        "2024-02-29T12:30:00.",
        "2024-02-29T12:30:00.1234567890",
        "+10000-01-01T00:00:00",
        "-0044-03-15T00:00:00",
        "\u{e4}T12:30:00",
    ];
    each!(
        "chrono": chrono::NaiveDateTime, "time": time::PrimitiveDateTime,
        "jiff": jiff::civil::DateTime
        => refused(&texts)
    );
    #[cfg(all(feature = "chrono", feature = "time"))]
    same_schema!(chrono::NaiveDateTime, time::PrimitiveDateTime);
    #[cfg(all(feature = "chrono", feature = "jiff"))]
    same_schema!(chrono::NaiveDateTime, jiff::civil::DateTime);
}

/// The years that a type has and the scalar has no text for.
#[tokio::test]
async fn a_year_that_the_scalar_does_not_have_is_an_error_at_its_field() {
    struct Query;

    #[Object]
    impl Query {
        #[cfg(feature = "chrono")]
        async fn chrono(&self) -> Option<chrono::NaiveDateTime> {
            Some(chrono::NaiveDateTime::MAX)
        }

        #[cfg(feature = "time")]
        async fn time(&self) -> Option<time::PrimitiveDateTime> {
            Some(time::PrimitiveDateTime::MIN)
        }

        #[cfg(feature = "time")]
        async fn time_utc(&self) -> Option<time::UtcDateTime> {
            Some(time::UtcDateTime::MIN)
        }

        #[cfg(feature = "time")]
        async fn time_instant(&self) -> Option<time::Timestamp> {
            Some(time::Timestamp::MIN)
        }

        #[cfg(feature = "jiff")]
        async fn jiff(&self) -> Option<jiff::civil::DateTime> {
            Some(jiff::civil::DateTime::MIN)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    for (on, field) in [
        (cfg!(feature = "chrono"), "chrono"),
        (cfg!(feature = "time"), "time"),
        (cfg!(feature = "time"), "timeUtc"),
        (cfg!(feature = "time"), "timeInstant"),
        (cfg!(feature = "jiff"), "jiff"),
    ] {
        if on {
            let response = schema.execute(format!("{{ {field} }}")).await;
            assert_eq!(response.data, value!({ field: null }));
            assert_eq!(response.errors.len(), 1, "{field}");
        }
    }
}

#[cfg(any(feature = "chrono-duration", feature = "jiff", feature = "time"))]
#[tokio::test]
async fn a_duration() {
    let texts = [
        ("PT0S", "PT0S"),
        ("PT90M", "PT1H30M"),
        ("P2W", "P14D"),
        ("P1DT2H30M", "P1DT2H30M"),
        ("PT0.5S", "PT0.500S"),
        ("PT1.000000001S", "PT1.000000001S"),
    ];
    each!(
        "chrono-duration": chrono::Duration, "time": time::Duration,
        "jiff": jiff::SignedDuration
        => written("Duration", &texts)
    );
    let texts = [
        "-PT15M",
        "P1Y",
        "P1M",
        "PT",
        "1:30:00",
        // More seconds than any of them has.
        "PT18446744073709551615S",
    ];
    each!(
        "chrono-duration": chrono::Duration, "time": time::Duration,
        "jiff": jiff::SignedDuration
        => refused(&texts)
    );
    // The type of `chrono` counts milliseconds, and holds a thousandth of the others.
    each!(
        "time": time::Duration, "jiff": jiff::SignedDuration
        => written(
            "Duration",
            &[("PT9223372036854775807S", "P106751991167300DT15H30M7S")]
        )
    );
    each!("chrono-duration": chrono::Duration => refused(&["PT9223372036854775807S"]));
    #[cfg(all(feature = "chrono", feature = "chrono-duration", feature = "time"))]
    same_schema!(chrono::Duration, time::Duration);
    #[cfg(all(feature = "chrono", feature = "chrono-duration", feature = "jiff"))]
    same_schema!(chrono::Duration, jiff::SignedDuration);
}

#[cfg(feature = "time")]
#[tokio::test]
async fn a_negative_duration_of_time_is_an_error_at_its_field() {
    struct Query;

    #[Object]
    impl Query {
        async fn before(&self) -> Option<time::Duration> {
            Some(time::Duration::nanoseconds(-1))
        }

        async fn after(&self) -> time::Duration {
            time::Duration::nanoseconds(1)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ before after }").await;
    assert_eq!(
        response.data,
        value!({ "before": null, "after": "PT0.000000001S" })
    );
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.errors[0].message, "a negative duration");
}

#[cfg(any(feature = "chrono-tz", feature = "jiff"))]
#[tokio::test]
async fn a_time_zone() {
    let texts = [
        ("Europe/Vienna", "Europe/Vienna"),
        ("UTC", "UTC"),
        // The name is longer than what a view holds.
        (
            "America/Argentina/Buenos_Aires",
            "America/Argentina/Buenos_Aires",
        ),
    ];
    each!(
        "chrono-tz": chrono_tz::Tz, "jiff": jiff::tz::TimeZone
        => written("TimeZone", &texts)
    );
    let texts = ["", "Europe/Nowhere", "+01:00", "Etc/Unknown", "../UTC"];
    each!(
        "chrono-tz": chrono_tz::Tz, "jiff": jiff::tz::TimeZone
        => refused(&texts)
    );
    // `jiff` finds a name whatever its case is, and writes the right one.
    each!(
        "jiff": jiff::tz::TimeZone
        => written("TimeZone", &[("europe/vienna", "Europe/Vienna")])
    );
    each!("chrono-tz": chrono_tz::Tz => refused(&["europe/vienna"]));
    #[cfg(all(feature = "chrono-tz", feature = "jiff"))]
    same_schema!(chrono_tz::Tz, jiff::tz::TimeZone);
}

#[cfg(feature = "jiff")]
#[tokio::test]
async fn a_time_zone_without_a_name_is_an_error_at_its_field() {
    use jiff::tz::{TimeZone, offset};

    #[derive(SimpleObject)]
    struct Query {
        held: Option<TimeZone>,
    }

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Root {
        inner: Query,
    }

    #[ComplexObject]
    impl Root {
        async fn returned(&self) -> Option<TimeZone> {
            self.inner.held.clone()
        }
    }

    for zone in [
        TimeZone::fixed(offset(1)),
        TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap(),
        TimeZone::unknown(),
    ] {
        let root = Root {
            inner: Query { held: Some(zone) },
        };
        let schema = Schema::new(root, EmptyMutation, EmptySubscription).unwrap();
        let response = schema.execute("{ returned inner { held } }").await;
        assert_eq!(
            response.data,
            value!({ "returned": null, "inner": { "held": null } })
        );
        let messages: Vec<_> = response.errors.iter().map(|err| &*err.message).collect();
        assert_eq!(messages, ["a time zone without a name"; 2]);
    }
}

/// While a program moves from one to the other it has both.
#[cfg(all(feature = "chrono", feature = "time", feature = "jiff"))]
#[tokio::test]
async fn a_schema_may_have_the_types_of_all_three() {
    #[derive(SimpleObject)]
    struct Query {
        a: chrono::NaiveDateTime,
        b: time::PrimitiveDateTime,
        c: jiff::civil::DateTime,
        d: chrono::DateTime<chrono::Utc>,
        e: time::OffsetDateTime,
        f: time::Timestamp,
        g: jiff::Timestamp,
    }

    let query = Query {
        a: chrono::DateTime::UNIX_EPOCH.naive_utc(),
        b: time::OffsetDateTime::UNIX_EPOCH.date().midnight(),
        c: jiff::civil::date(1970, 1, 1).at(0, 0, 0, 0),
        d: chrono::DateTime::UNIX_EPOCH,
        e: time::OffsetDateTime::UNIX_EPOCH,
        f: time::OffsetDateTime::UNIX_EPOCH.into(),
        g: jiff::Timestamp::UNIX_EPOCH,
    };
    let schema = Schema::new(query, EmptyMutation, EmptySubscription).unwrap();
    for scalar in ["scalar LocalDateTime", "scalar DateTime"] {
        assert_eq!(schema.sdl().matches(scalar).count(), 1);
    }
    let response = schema.execute("{ a b c d e f g }").await;
    let (local, utc) = ("1970-01-01T00:00:00", "1970-01-01T00:00:00Z");
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "a": local, "b": local, "c": local, "d": utc, "e": utc, "f": utc, "g": utc })
    );
}

/// While a program moves from one to the other it has both.
#[cfg(all(feature = "chrono-tz", feature = "jiff"))]
#[tokio::test]
async fn a_schema_may_have_the_time_zones_of_both() {
    struct Query;

    #[Object]
    impl Query {
        async fn old(&self, zone: chrono_tz::Tz) -> chrono_tz::Tz {
            zone
        }

        async fn new(&self, zone: jiff::tz::TimeZone) -> jiff::tz::TimeZone {
            zone
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(schema.sdl().matches("scalar TimeZone").count(), 1);
    let query = r#"{ old(zone: "Asia/Tokyo") new(zone: "Asia/Tokyo") }"#;
    let response = schema.execute(query).await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({ "old": "Asia/Tokyo", "new": "Asia/Tokyo" })
    );
}
