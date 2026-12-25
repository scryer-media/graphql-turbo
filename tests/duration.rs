// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalar `Duration`: ISO 8601 text for a length of time.

#![cfg(feature = "resolvers")]

use std::time::Duration as Std;

use graphql_turbo::{DurationError as E, *};

const DAY: u64 = 24 * 60 * 60;

#[test]
fn there_is_one_way_to_write_a_duration() {
    for (text, written, seconds, nanos) in [
        // Those of the published scalars.
        ("PT1H", "PT1H", 3600, 0),
        ("PT30M", "PT30M", 1800, 0),
        ("P1DT2H30M", "P1DT2H30M", DAY + 9000, 0),
        ("P2W", "P14D", 14 * DAY, 0),
        ("PT1H30M45S", "PT1H30M45S", 5445, 0),
        ("PT0.5S", "PT0.500S", 0, 500_000_000),
        ("P1DT12H", "P1DT12H", DAY + 43_200, 0),
        ("PT2M", "PT2M", 120, 0),
        ("PT120S", "PT2M", 120, 0),
        ("PT90M", "PT1H30M", 5400, 0),
        ("PT0.000000001S", "PT0.000000001S", 0, 1),
        // Nothing, in several ways.
        ("PT0S", "PT0S", 0, 0),
        ("P0D", "PT0S", 0, 0),
        ("P0W", "PT0S", 0, 0),
        ("PT0.000S", "PT0S", 0, 0),
        // Parts that are left out, and what holds more than the next.
        ("PT1H5S", "PT1H5S", 3605, 0),
        ("P1DT0.25S", "P1DT0.250S", DAY, 250_000_000),
        ("PT36H", "P1DT12H", DAY + 43_200, 0),
        ("P007DT0H", "P7D", 7 * DAY, 0),
        (
            "PT18446744073709551615.999999999S",
            "P213503982334601DT7H15.999999999S",
            u64::MAX,
            999_999_999,
        ),
    ] {
        let value = Duration::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"));
        assert_eq!(value.0, Std::new(seconds, nanos), "{text}");
        assert_eq!(value.to_string(), written);
        assert_eq!(Duration::parse(written), Ok(value));
        assert_eq!(to_value(value).unwrap(), Value::from(written));
        assert_eq!(from_value::<Duration>(Value::from(text)).unwrap(), value);
    }
    // The longest text there is.
    let long = Duration(Std::new(213_503_982_334_600 * DAY + DAY - 1, 999_999_999));
    assert_eq!(long.to_string(), "P213503982334600DT23H59M59.999999999S");
}

#[test]
fn what_is_no_duration_is_refused() {
    for (text, err) in [
        ("", E::Format),
        ("1 hour", E::Format),
        ("90", E::Format),
        ("1:30:00", E::Format),
        ("pt1h", E::Format),
        ("+PT1H", E::Format),
        ("-PT15M", E::Negative),
        ("-P1D", E::Negative),
        ("P1DT-2H", E::Negative),
        ("P1Y", E::Years),
        ("P1M", E::Months),
        ("P1W2D", E::Weeks),
        ("P1DT1H1W", E::Unit),
        ("P1D1W", E::Weeks),
        ("P1WT1H", E::Weeks),
        ("P1W1W", E::Weeks),
        ("P", E::Empty),
        ("PT", E::Empty),
        ("P1DT", E::Empty),
        ("P1H", E::Unit),
        ("P1S", E::Unit),
        ("PT1D", E::Unit),
        ("PT1Y", E::Unit),
        ("PT1M1H", E::Unit),
        ("PT1S1S", E::Unit),
        ("PT1", E::Unit),
        ("PT1h", E::Unit),
        ("PT1,5S", E::Unit),
        ("PT1S ", E::Number),
        ("PT1ST", E::Number),
        ("PTS", E::Number),
        ("PT.5S", E::Number),
        ("P\u{e9}", E::Number),
        ("P0.5D", E::Fraction),
        ("PT1.5H", E::Fraction),
        ("PT1.0M", E::Fraction),
        ("PT1.S", E::EmptyFraction),
        ("PT0.0000000001S", E::LongFraction),
        ("PT18446744073709551616S", E::OutOfRange),
        ("PT18446744073709551615S1", E::Unit),
        ("PT1M18446744073709551615S", E::OutOfRange),
        ("P213503982334602D", E::OutOfRange),
        ("P99999999999999999999999W", E::OutOfRange),
    ] {
        assert_eq!(Duration::parse(text), Err(err), "{text}");
    }
}

struct Query;

#[Object]
impl Query {
    async fn own(&self, value: Duration) -> Duration {
        value
    }

    async fn std(&self, value: Std) -> Std {
        value
    }

    #[cfg(feature = "chrono-duration")]
    async fn chrono(&self, value: chrono::Duration) -> chrono::Duration {
        value
    }

    #[cfg(feature = "chrono-duration")]
    async fn negative(&self) -> Option<chrono::Duration> {
        Some(chrono::Duration::seconds(-1))
    }

    #[cfg(feature = "jiff")]
    async fn jiff(&self, value: jiff::SignedDuration) -> jiff::SignedDuration {
        value
    }

    #[cfg(feature = "jiff")]
    async fn before(&self) -> Option<jiff::SignedDuration> {
        Some(jiff::SignedDuration::from_nanos(-1))
    }

    /// Not the same scalar, and may be in the same schema.
    #[cfg(feature = "jiff")]
    async fn span(&self, value: jiff::Span) -> jiff::Span {
        value
    }
}

#[tokio::test]
async fn a_schema_has_the_scalar_once() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("scalar Duration\n").count(), 1, "{sdl}");

    let mut fields = vec!["own", "std"];
    if cfg!(feature = "chrono-duration") {
        fields.push("chrono");
        let response = schema.execute("{ negative }").await;
        assert_eq!(response.data, value!({ "negative": null }));
        assert_eq!(response.errors[0].message, "a negative duration");

        // More than the type has.
        let query = r#"{ chrono(value: "P213503982334601D") }"#;
        let response = schema.execute(query).await;
        assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    }
    if cfg!(feature = "jiff") {
        fields.push("jiff");
        let query = r#"{ before span(value: "P1Y2M") }"#;
        let response = schema.execute(query).await;
        assert_eq!(response.data, value!({ "before": null, "span": "P1Y2M" }));
        assert_eq!(response.errors[0].message, "a negative duration");
        assert_eq!(sdl.matches("scalar Span ").count(), 1, "{sdl}");

        let query = r#"{ jiff(value: "P213503982334601D") }"#;
        let response = schema.execute(query).await;
        assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    }
    for field in fields {
        let query = format!(r#"{{ value: {field}(value: "PT90M") }}"#);
        let data = schema.execute(query).await.into_result().unwrap().data;
        assert_eq!(data, value!({ "value": "PT1H30M" }));
        let response = schema
            .execute(format!(r#"{{ {field}(value: "P1M") }}"#))
            .await;
        assert_eq!(response.errors.len(), 1, "{field}");
        assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
    }
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_it() {
    use graphql_turbo::dynamic::*;

    let field = Field::new("same", TypeRef::named_nn(TypeRef::DURATION), |ctx| {
        FieldFuture::new(async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) })
    });
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::DURATION));
    let query = Object::new("Query").field(field.argument(value));
    let schema = Schema::build("Query", None, None)
        .register(query)
        .finish()
        .unwrap();
    assert!(schema.execute(r#"{ same(value: "PT1H") }"#).await.is_ok());
    assert!(schema.execute(r#"{ same(value: "PT1") }"#).await.is_err());
}
