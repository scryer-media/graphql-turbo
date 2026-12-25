// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{collections::BTreeMap, fmt::Debug};

use bytes::Bytes;
use graphql_turbo_value::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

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
