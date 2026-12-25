// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalars `BigInt` and `BigDecimal`: exact, as text.
#![cfg(all(feature = "resolvers", feature = "big-numbers"))]

use std::{
    cmp::Ordering,
    hash::{BuildHasher, RandomState},
};

use graphql_turbo::{BigDecimalError as D, BigIntError as I, *};

fn int(text: &str) -> BigInt {
    BigInt::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

fn decimal(text: &str) -> BigDecimal {
    BigDecimal::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

#[test]
fn an_integer_is_kept_as_it_is() {
    for text in [
        "0",
        "7",
        "-7",
        "10",
        "9223372036854775808",
        "-170141183460469231731687303715884105729",
        &"9".repeat(4096),
        &format!("-{}", "9".repeat(4096)),
    ] {
        let value = int(text);
        assert_eq!(value.as_str(), text);
        assert_eq!(value.to_string(), text);
        assert_eq!(text.parse(), Ok(value.clone()));
        assert_eq!(to_value(&value).unwrap(), Value::from(text));
        assert_eq!(from_value::<BigInt>(Value::from(text)).unwrap(), value);
    }
    assert_eq!(int("-0").as_str(), "0");
    assert_eq!(
        format!("{:>5}|{:<5}|{:05}", int("-42"), int("42"), int("-42")),
        "  -42|42   |-0042"
    );
}

#[test]
fn what_is_no_integer_is_refused() {
    for (text, err) in [
        ("", I::Format),
        ("-", I::Format),
        ("+1", I::Format),
        ("--1", I::Format),
        (" 1", I::Format),
        ("1 ", I::Format),
        ("1.0", I::Format),
        ("1e3", I::Format),
        ("0x10", I::Format),
        ("1_000", I::Format),
        ("\u{661}", I::Format),
        ("NaN", I::Format),
        ("Infinity", I::Format),
        ("01", I::LeadingZero),
        ("-00", I::LeadingZero),
        (&"9".repeat(4097), I::TooManyDigits),
    ] {
        assert_eq!(BigInt::parse(text), Err(err), "{text}");
        assert!(from_value::<BigInt>(Value::from(text)).is_err(), "{text}");
    }
    assert_eq!(BigInt::parse_with_limit("-123", 3), Ok(int("-123")));
    assert_eq!(BigInt::parse_with_limit("1234", 3), Err(I::TooManyDigits));
}

#[test]
fn a_decimal_keeps_its_scale_and_loses_its_exponent() {
    for (text, plain, scale) in [
        ("0", "0", 0),
        ("1.50", "1.50", 2),
        ("-1.50", "-1.50", 2),
        ("0.00", "0.00", 2),
        ("-0", "0", 0),
        ("-0.00", "0.00", 2),
        ("1e0", "1", 0),
        ("1.5e0", "1.5", 1),
        ("1e3", "1000", 0),
        ("1E+3", "1000", 0),
        ("1e003", "1000", 0),
        ("1.50e3", "1500", 0),
        ("1.50e1", "15.0", 1),
        ("1.50e2", "150", 0),
        ("1.5e-3", "0.0015", 4),
        ("-1.5e-3", "-0.0015", 4),
        ("150e-1", "15.0", 1),
        ("150e-3", "0.150", 3),
        ("150e-4", "0.0150", 4),
        ("0.0012e2", "0.12", 2),
        ("0.0012e4", "12", 0),
        ("0.0012e5", "120", 0),
        ("0e5", "0", 0),
        ("0e999999999999999999999", "0", 0),
        ("0.00e1", "0.0", 1),
        ("0e-3", "0.000", 3),
        ("-0e-3", "0.000", 3),
        (
            "123456789012345678901234567890.1",
            "123456789012345678901234567890.1",
            1,
        ),
    ] {
        let value = decimal(text);
        assert_eq!(value.as_str(), plain, "{text}");
        assert_eq!(value.to_string(), plain);
        assert_eq!(value.scale(), scale, "{text}");
        assert_eq!(decimal(plain), value);
        assert_eq!(to_value(&value).unwrap(), Value::from(plain));
        assert_eq!(from_value::<BigDecimal>(Value::from(text)).unwrap(), value);
    }
}

#[test]
fn what_is_no_decimal_is_refused() {
    for (text, err) in [
        ("", D::Format),
        ("-", D::Format),
        ("+1.5", D::Format),
        (".5", D::Format),
        ("1.", D::Format),
        ("1.e3", D::Format),
        ("1e", D::Format),
        ("1e+", D::Format),
        ("1e+-3", D::Format),
        ("1e-+3", D::Format),
        ("1e3.5", D::Format),
        ("1,5", D::Format),
        ("1.5 ", D::Format),
        ("1.5.5", D::Format),
        ("NaN", D::Format),
        ("-Infinity", D::Format),
        ("inf", D::Format),
        ("01.5", D::LeadingZero),
        ("-00", D::LeadingZero),
        ("1e4096", D::TooManyDigits),
        ("1e-4096", D::TooManyDigits),
        ("1e99999999999999999999999", D::TooManyDigits),
        ("1e-99999999999999999999999", D::TooManyDigits),
        ("0e-4096", D::TooManyDigits),
        (&format!("0.{}", "0".repeat(4096)), D::TooManyDigits),
        (&"9".repeat(4097), D::TooManyDigits),
    ] {
        assert_eq!(BigDecimal::parse(text).unwrap_err(), err, "{text}");
        assert!(
            from_value::<BigDecimal>(Value::from(text)).is_err(),
            "{text}"
        );
    }
    assert_eq!(decimal("1e4095").as_str().len(), 4096);
    assert_eq!(decimal("1e-4095").scale(), 4095);
}

#[test]
fn numbers_are_compared_by_their_value() {
    let ascending = [
        "-1e40", "-100", "-99.5", "-10", "-9.51", "-9.5", "-0.1", "-0.01", "0", "0.001", "0.01",
        "0.1", "0.11", "0.2", "1", "1.05", "1.5", "2", "9.99", "10", "10.5", "99", "100", "1e40",
    ];
    for (i, a) in ascending.iter().enumerate() {
        for (j, b) in ascending.iter().enumerate() {
            assert_eq!(decimal(a).cmp(&decimal(b)), i.cmp(&j), "{a} {b}");
            assert_eq!(decimal(a) == decimal(b), i == j, "{a} {b}");
            if !a.contains(['.', 'e']) && !b.contains(['.', 'e']) {
                assert_eq!(int(a).cmp(&int(b)), i.cmp(&j), "{a} {b}");
            }
        }
    }
    let state = RandomState::new();
    for (a, b) in [
        ("1.5", "1.50"),
        ("0", "-0.000"),
        ("100", "1.00e2"),
        ("-7", "-7.0"),
    ] {
        let (a, b) = (decimal(a), decimal(b));
        assert_eq!(a, b);
        assert_eq!(a.cmp(&b), Ordering::Equal);
        assert_eq!(state.hash_one(&a), state.hash_one(&b));
    }
}

#[test]
fn integers_are_converted_exactly() {
    for value in [
        i128::MIN,
        i64::MIN.into(),
        -1,
        0,
        1,
        u64::MAX.into(),
        i128::MAX,
    ] {
        assert_eq!(BigInt::from(value).as_str(), value.to_string());
        assert_eq!(i128::try_from(&BigInt::from(value)), Ok(value));
        assert_eq!(i128::try_from(&BigDecimal::from(value)), Ok(value));
        assert_eq!(
            i64::try_from(&BigInt::from(value)).ok(),
            i64::try_from(value).ok()
        );
        assert_eq!(
            u64::try_from(&BigInt::from(value)).ok(),
            u64::try_from(value).ok()
        );
        assert_eq!(
            u128::try_from(&BigInt::from(value)).ok(),
            u128::try_from(value).ok()
        );
    }
    let above = int("340282366920938463463374607431768211456");
    assert_eq!(u128::try_from(&above), Err(I::OutOfRange));
    assert_eq!(BigDecimal::from(above.clone()), decimal(above.as_str()));
    assert_eq!(i64::try_from(&decimal("12.00")), Ok(12));
    assert_eq!(i64::try_from(&decimal("12.01")), Err(D::Fraction));
    assert_eq!(i64::try_from(&decimal("1e19")), Err(D::OutOfRange));
    assert_eq!(BigInt::try_from(&decimal("-1e2")), Ok(int("-100")));
    assert_eq!(BigInt::try_from(&decimal("0.5")), Err(D::Fraction));
}

struct Query;

#[Object]
impl Query {
    async fn int(&self, value: BigInt) -> BigInt {
        value
    }

    async fn decimal(&self, value: BigDecimal) -> BigDecimal {
        value
    }

    async fn long_number(&self) -> BigInt {
        int(&"9".repeat(4000))
    }
}

fn schema() -> SchemaBuilder<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query, EmptyMutation, EmptySubscription)
}

fn cases() -> Vec<(
    &'static str,
    &'static str,
    Result<&'static str, &'static str>,
)> {
    vec![
        (
            "int",
            r#""12345678901234567890123""#,
            Ok("12345678901234567890123"),
        ),
        ("int", "42", Ok("42")),
        ("int", "-9223372036854775808", Ok("-9223372036854775808")),
        ("int", "18446744073709551615", Ok("18446744073709551615")),
        ("int", "18446744073709551616", Err("send it as text")),
        ("int", "1.0", Err("send it as text")),
        ("int", "1e3", Err("send it as text")),
        ("int", r#""1.5""#, Err("no integer")),
        ("int", "true", Err("expected type")),
        ("decimal", r#""1.50""#, Ok("1.50")),
        ("decimal", r#""1.5e-3""#, Ok("0.0015")),
        ("decimal", "42", Ok("42")),
        (
            "decimal",
            "18446744073709551615",
            Ok("18446744073709551615"),
        ),
        ("decimal", "1.5", Err("send it as text")),
        ("decimal", "18446744073709551616", Err("send it as text")),
        ("decimal", r#""NaN""#, Err("no decimal number")),
    ]
}

fn check(response: Response, field: &str, input: &str, expected: Result<&str, &str>) {
    match expected {
        Ok(text) => {
            let data = response
                .into_result()
                .unwrap_or_else(|err| panic!("{input}: {err:?}"))
                .data;
            assert_eq!(
                data,
                Value::Object(
                    [(Name::new(field), Value::from(text))]
                        .into_iter()
                        .collect()
                )
            );
        }
        Err(why) => {
            let [err] = &response.errors[..] else {
                panic!("{input}: {response:?}")
            };
            assert!(err.message.contains(why), "{input}: {}", err.message);
            assert_eq!(err.code, Some(ErrorCode::BadUserInput), "{input}");
        }
    }
}

/// The literals of a document and the values of variables, which come through
/// the JSON library.
#[tokio::test]
async fn both_go_through_a_request() {
    let schema = schema().finish().unwrap();
    for (field, input, expected) in cases() {
        let query = format!("{{ {field}(value: {input}) }}");
        check(schema.execute(query).await, field, input, expected);

        let ty = if field == "int" {
            "BigInt"
        } else {
            "BigDecimal"
        };
        let query = format!("query($value: {ty}!) {{ {field}(value: $value) }}");
        let body = format!(r#"{{"query":"{query}","variables":{{"value":{input}}}}}"#);
        let request: Request = json::from_slice(body.as_bytes()).unwrap();
        check(schema.execute(request).await, field, input, expected);
    }
}

#[tokio::test]
async fn a_schema_limits_the_digits() {
    for validation in [ValidationMode::Strict, ValidationMode::Fast] {
        let schema = schema()
            .limit_big_number_digits(4)
            .validation_mode(validation)
            .finish()
            .unwrap();
        for (field, input, expected) in [
            ("int", r#""-1234""#, Ok("-1234")),
            ("int", r#""12345""#, Err("too many digits")),
            ("decimal", r#""1e3""#, Ok("1000")),
            ("decimal", r#""1e1000000000""#, Err("too many digits")),
        ] {
            let query = format!("{{ {field}(value: {input}) }}");
            check(schema.execute(query).await, field, input, expected);
        }
        // It is for what a client sends.
        let response = schema.execute("{ longNumber }").await;
        assert!(response.is_ok(), "{:?}", response.errors);
    }
}

#[test]
fn the_schema_says_what_is_accepted() {
    let sdl = schema().finish().unwrap().sdl();
    for text in [
        "\nscalar BigInt\n",
        "\nscalar BigDecimal\n",
        "An integer of any size, as text such as `\"12345678901234567890\"`. An integer that fits \
         in 64 bits is also accepted as a number.",
        "One with a point or an exponent has to be text.",
    ] {
        assert!(sdl.contains(text), "{sdl}");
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
        .field(field("int", TypeRef::BIG_INT))
        .field(field("decimal", TypeRef::BIG_DECIMAL))
        .field(Field::new(
            "longNumber",
            TypeRef::named(TypeRef::BIG_INT),
            |_| FieldFuture::new(async { Ok(Some(Value::from("9".repeat(4000)))) }),
        ));
    let schema = Schema::build("Query", None, None)
        .limit_big_number_digits(4)
        .register(query)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("\nscalar BigInt\n").count(), 1, "{sdl}");
    let response = schema
        .execute(r#"{ int(value: "1234") decimal(value: "1.50") longNumber }"#)
        .await;
    assert!(response.is_ok(), "{:?}", response.errors);
    for query in [
        r#"{ int(value: "12345") }"#,
        "{ int(value: 1.5) }",
        "{ decimal(value: 1.5) }",
        r#"{ decimal(value: "1e4") }"#,
    ] {
        assert!(schema.execute(query).await.is_err(), "{query}");
    }
}
