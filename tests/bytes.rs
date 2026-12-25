// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalar `Bytes`: base64 text for any bytes.

#![cfg(feature = "resolvers")]

use graphql_turbo::{BytesError as E, *};

fn bytes(text: &str) -> Vec<u8> {
    let Bytes(bytes) = Bytes::parse(text).unwrap_or_else(|err| panic!("{text}: {err}"));
    bytes
}

/// The test vectors of RFC 4648, section 10.
#[test]
fn base64_is_the_one_of_the_rfc() {
    for (plain, text) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(bytes(text), plain.as_bytes());
        assert_eq!(bytes(text.trim_end_matches('=')), plain.as_bytes());
        let value = Bytes::from(plain.as_bytes());
        assert_eq!(value.to_string(), text);
        assert_eq!(to_value(&value).unwrap(), Value::from(text));
        assert_eq!(from_value::<Bytes>(Value::from(text)).unwrap(), value);
    }
}

#[test]
fn both_alphabets_are_read_and_one_is_written() {
    let all: Vec<u8> = (0..=255).cycle().take(5000).collect();
    for len in [0, 1, 2, 3, 47, 48, 49, 767, 768, 769, 5000] {
        let value = Bytes::from(&all[..len]);
        let text = value.to_string();
        let url_safe = text.replace('+', "-").replace('/', "_");
        for text in [&text, &url_safe] {
            assert_eq!(bytes(text), value.0);
            assert_eq!(bytes(text.trim_end_matches('=')), value.0);
        }
        assert_eq!(Value::from(value), Value::from(text));
    }
    assert_eq!(bytes("-_8="), [0xfb, 0xff]);
    assert_eq!(bytes("+/8"), [0xfb, 0xff]);
}

#[test]
fn what_is_no_base64_is_refused() {
    let line = "Zm9v".repeat(20);
    for (text, err) in [
        ("Z", E::Length),
        ("Zm9vY", E::Length),
        ("Zg=", E::Length),
        ("Zg===", E::Length),
        ("Zm9v=", E::Length),
        ("Zm9v====", E::Length),
        ("=", E::Length),
        ("Zg==Zg==", E::Alphabet),
        ("Zm9v\n", E::Length),
        ("Zm9 ", E::Alphabet),
        ("+_8=", E::Alphabet),
        ("Zm\u{e4}", E::Alphabet),
        (&format!("{line}Zm9*{line}"), E::Alphabet),
        ("Zh==", E::Trailing),
        ("Zh", E::Trailing),
        ("Zm9=", E::Trailing),
        ("-_9", E::Trailing),
    ] {
        assert_eq!(Bytes::parse(text), Err(err), "{text}");
    }
}

#[test]
fn a_text_for_too_much_is_not_decoded() {
    for text in ["Zm9v", "Zm8=", "Zm8"] {
        let len = bytes(text).len() as u32;
        assert!(Bytes::parse_with_limit(text, len).is_ok());
        assert_eq!(Bytes::parse_with_limit(text, len - 1), Err(E::TooLong));
    }
    // What is wrong with it does not matter then.
    assert_eq!(Bytes::parse_with_limit("****", 2), Err(E::TooLong));
    assert_eq!(Bytes::parse_with_limit("", 0), Ok(Bytes::default()));
}

struct Query;

#[Object]
impl Query {
    async fn own(&self, value: Bytes) -> Bytes {
        value
    }

    async fn other(&self, value: bytes::Bytes) -> bytes::Bytes {
        value
    }

    async fn kept(&self) -> Vec<Option<Bytes>> {
        vec![Some(Bytes(vec![0; 4])), None]
    }
}

#[tokio::test]
async fn a_schema_has_the_scalar_once() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_decoded_bytes(6)
        .finish()
        .unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("scalar Bytes\n").count(), 1, "{sdl}");

    for field in ["own", "other"] {
        let literal = Request::new(format!(r#"{{ value: {field}(value: "-_8") }}"#));
        let query = format!("query($value: Bytes!) {{ value: {field}(value: $value) }}");
        let variable =
            Request::new(query).variables(Variables::from_value(value!({ "value": "+/8=" })));
        for request in [literal, variable] {
            let response = schema.execute(request).await;
            let json = json::to_string(&response).unwrap();
            assert_eq!(json, r#"{"data":{"value":"+/8="}}"#);
        }

        let six = schema
            .execute(format!(r#"{{ {field}(value: "Zm9vYmFy") }}"#))
            .await;
        assert!(six.is_ok(), "{:?}", six.errors);
        for value in [r#""Zm9vYmFyZg==""#, r#""Zg=""#] {
            let response = schema
                .execute(format!("{{ {field}(value: {value}) }}"))
                .await;
            assert_eq!(response.errors.len(), 1, "{field} {value}");
            assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
        }
        assert!(
            schema
                .execute(format!("{{ {field}(value: [1]) }}"))
                .await
                .is_err()
        );
    }
    let data = schema.execute("{ kept }").await.into_result().unwrap().data;
    assert_eq!(data, value!({ "kept": ["AAAAAA==", null] }));
}

#[cfg(feature = "dynamic-schema")]
#[tokio::test]
async fn a_dynamic_schema_has_it() {
    use graphql_turbo::dynamic::*;

    let field = Field::new("same", TypeRef::named_nn(TypeRef::BYTES), |ctx| {
        FieldFuture::new(async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) })
    });
    let value = InputValue::new("value", TypeRef::named_nn(TypeRef::BYTES));
    // More than an argument may be.
    let long = Field::new("long", TypeRef::named_nn(TypeRef::BYTES), |_| {
        FieldFuture::new(async { Ok(Some(Value::from("Zm9vYmFy"))) })
    });
    let query = Object::new("Query")
        .field(field.argument(value))
        .field(long);
    let schema = Schema::build("Query", None, None)
        .register(query)
        .limit_decoded_bytes(3)
        .finish()
        .unwrap();
    let response = schema.execute(r#"{ same(value: "Zm9v") long }"#).await;
    let expected = value!({ "same": "Zm9v", "long": "Zm9vYmFy" });
    assert_eq!(response.into_result().unwrap().data, expected);
    assert!(
        schema
            .execute(r#"{ same(value: "Zm9vYg") }"#)
            .await
            .is_err()
    );
}
