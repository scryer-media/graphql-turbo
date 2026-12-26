// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{collections::BTreeMap, fmt::Debug};

use bytes::Bytes;
use graphql_turbo_value::*;
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, Error, Unexpected},
};

fn test_value<T: Serialize + DeserializeOwned + Clone + PartialEq + Debug>(value: T) {
    assert_eq!(
        from_value::<T>(to_value(value.clone()).unwrap()).unwrap(),
        value
    )
}

#[test]
fn test_serde() {
    test_value(true);
    test_value(100i32);
    test_value(1.123f64);
    test_value(Some(100i32));
    test_value(ConstValue::Null);
    test_value(vec![0i32, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    test_value(b"123456".to_vec());

    #[derive(Debug, Serialize, Deserialize, Eq, PartialEq, Clone)]
    struct NewType(i32);
    test_value(NewType(100i32));

    #[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Hash, Copy, Clone, Ord, PartialOrd)]
    enum Enum {
        A,
        B,
    }
    test_value(Enum::A);
    test_value(Enum::B);

    let mut obj = BTreeMap::<Name, ConstValue>::new();
    obj.insert(Name::new("A"), ConstValue::Number(10.into()));
    obj.insert(Name::new("B"), ConstValue::Number(20.into()));
    test_value(obj);

    let mut obj = BTreeMap::<Enum, ConstValue>::new();
    obj.insert(Enum::A, ConstValue::Number(10.into()));
    obj.insert(Enum::B, ConstValue::Number(20.into()));
    test_value(obj);

    #[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
    struct Struct {
        a: i32,
        b: Option<Enum>,
    }
    test_value(Struct {
        a: 100,
        b: Some(Enum::B),
    });
}

#[test]
fn test_binary() {
    assert_eq!(
        to_value(Bytes::from_static(b"123456")).unwrap(),
        ConstValue::Binary(Bytes::from_static(b"123456"))
    );

    assert_eq!(
        from_value::<Bytes>(ConstValue::Binary(Bytes::from_static(b"123456"))).unwrap(),
        Bytes::from_static(b"123456")
    );
}

#[cfg(feature = "raw_value")]
#[test]
fn test_raw_value() {
    use serde_json::value::RawValue;

    #[derive(Serialize)]
    struct Struct {
        field: Box<RawValue>,
    }

    let object = Struct {
        field: RawValue::from_string("[0, 1, 2]".into()).unwrap(),
    };

    let value = to_value(&object).unwrap();
    let ConstValue::Object(fields) = &value else {
        panic!("expected an object, got {value:?}");
    };
    assert!(matches!(fields.get("field"), Some(ConstValue::Rendered(_))));
    assert_eq!(
        fields.get("field"),
        Some(&ConstValue::List(vec![0.into(), 1.into(), 2.into()]))
    );

    let mut json = Vec::new();
    value.write_json(&mut json);
    assert_eq!(json, br#"{"field":[0, 1, 2]}"#);
}

#[test]
fn test_numbers() {
    let json = r#"{"latitude": 12.34, "count": 5, "negative": -0.5}"#;
    let expected = [
        ("latitude", Number::from_f64(12.34).unwrap()),
        ("count", 5.into()),
        ("negative", Number::from_f64(-0.5).unwrap()),
    ];

    let value: ConstValue = serde_json::from_str(json).unwrap();
    assert_eq!(
        value,
        expected
            .map(|(name, number)| (Name::new(name), ConstValue::Number(number)))
            .into_iter()
            .collect::<graphql_turbo_value::hash::IndexMap<_, _>>()
            .into()
    );
    assert_eq!(
        serde_json::from_str::<Value>(json).unwrap(),
        value.clone().into_value().unwrap()
    );
    assert_eq!(to_value(&value).unwrap(), value);
}

#[test]
fn strings_are_displayed_as_graphql() {
    let value = ConstValue::from("a\"\\\n\r\t\u{1f}\u{7f}\u{9f}é");
    assert_eq!(value.to_string(), r#""a\"\\\n\r\t\u001f\u007f\u009fé""#);
}

#[test]
fn an_error_says_the_kind_of_a_value_and_not_the_value() {
    for (unexpected, kind) in [
        (Unexpected::Bool(true), "boolean"),
        (Unexpected::Unsigned(4321), "integer"),
        (Unexpected::Signed(-4321), "integer"),
        (Unexpected::Float(43.21), "floating point number"),
        (Unexpected::Char('x'), "character"),
        (Unexpected::Str("hunter2"), "string"),
        (Unexpected::Bytes(b"hunter2"), "byte array"),
        (Unexpected::Unit, "unit value"),
        (Unexpected::Option, "Option value"),
        (Unexpected::NewtypeStruct, "newtype struct"),
        (Unexpected::Seq, "sequence"),
        (Unexpected::Map, "map"),
        (Unexpected::Enum, "enum"),
        (Unexpected::UnitVariant, "unit variant"),
        (Unexpected::NewtypeVariant, "newtype variant"),
        (Unexpected::TupleVariant, "tuple variant"),
        (Unexpected::StructVariant, "struct variant"),
        // What serde has for an integer of 128 bits.
        (Unexpected::Other("integer `4321` as u128"), "value"),
    ] {
        let error = DeserializerError::invalid_type(unexpected, &"a dog");
        let expected = format!("invalid type: {kind}, expected a dog");
        assert_eq!(error.to_string(), expected);
        let error = DeserializerError::invalid_value(unexpected, &"a dog");
        let expected = format!("invalid value: {kind}, expected a dog");
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn an_error_of_a_derived_type_has_nothing_of_the_value() {
    #[derive(Debug, Deserialize)]
    enum None {}

    #[derive(Debug, Deserialize)]
    enum One {
        A,
    }

    #[derive(Debug, Deserialize)]
    enum Two {
        A,
        B(#[allow(dead_code)] u32),
    }

    #[derive(Debug, Deserialize)]
    enum Three {
        A,
        B,
        C,
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Dog {
        name: String,
    }

    #[track_caller]
    fn check<T: DeserializeOwned + Debug>(value: ConstValue, expected: &str) {
        let error = from_value::<T>(value).unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(!error.may_quote());
    }

    let text = || ConstValue::from("hunter2");
    check::<u32>(text(), "invalid type: string, expected u32");
    check::<char>(text(), "invalid value: string, expected a character");
    check::<u8>(value!(4321), "invalid value: integer, expected u8");
    check::<Vec<u8>>(text(), "invalid type: string, expected a sequence");
    check::<Vec<u8>>(value!([1, "hunter2"]), "invalid type: string, expected u8");
    check::<(u8, u8)>(
        value!([1, 2, 3]),
        "invalid length, expected fewer elements in array",
    );
    check::<BTreeMap<u8, u8>>(
        value!({ "hunter2": 1 }),
        "invalid type: string, expected u8",
    );
    check::<None>(text(), "unknown variant, there are no variants");
    check::<One>(text(), "unknown variant, expected `A`");
    check::<Two>(text(), "unknown variant, expected `A` or `B`");
    check::<Three>(text(), "unknown variant, expected one of `A`, `B`, `C`");
    check::<Two>(
        value!({ "hunter2": 1 }),
        "unknown variant, expected `A` or `B`",
    );
    check::<Two>(
        value!({ "B": "hunter2" }),
        "invalid type: string, expected u32",
    );
    check::<Two>(value!(4321), "invalid type: number, expected string or map");
    check::<Dog>(value!({ "hunter2": 1 }), "unknown field, expected `name`");
    check::<Dog>(value!({}), "missing field `name`");
}

#[test]
fn only_the_start_of_a_message_of_another_is_kept() {
    let error = DeserializerError::custom("no dog");
    assert_eq!(error.to_string(), "no dog");
    assert!(error.may_quote());

    let whole = "\u{e6}".repeat(256);
    assert_eq!(DeserializerError::custom(&whole).to_string(), whole);
    let long = "\u{e6}".repeat(1_000_000);
    let error = DeserializerError::custom(format_args!("{long}{long}"));
    assert_eq!(error.to_string(), format!("{whole}\u{2026}"));
}
