// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! No key of an object makes something else of it.

#![cfg(feature = "json")]

use graphql_turbo_value::*;
use serde::{Deserialize, Serialize};

/// What `serde_json` gives to a number that it hands over as text.
const KEY: &str = "$serde_json::private::Number";

fn object(value: ConstValue) -> ConstValue {
    ConstValue::Object([(Name::new(KEY), value)].into_iter().collect())
}

#[test]
fn an_object_stays_one() {
    let texts = [
        (
            r#"{"$serde_json::private::Number":"12"}"#,
            object("12".into()),
        ),
        (
            r#"{"$serde_json::private::Number":"no"}"#,
            object("no".into()),
        ),
        (r#"{"$serde_json::private::Number":12}"#, object(12.into())),
        (
            r#"{"\u0024serde_json::private::Number":"12"}"#,
            object("12".into()),
        ),
    ];
    for (text, expected) in texts {
        let nested = format!(r#"[{{"a":{text}}},{text},12,1.5]"#);
        let inner = ConstValue::Object([(Name::new("a"), expected.clone())].into_iter().collect());
        let list = vec![
            inner,
            expected.clone(),
            12.into(),
            ConstValue::from_f64(1.5).unwrap(),
        ];
        assert_eq!(json::from_str::<ConstValue>(text).unwrap(), expected);
        assert_eq!(
            json::from_str::<ConstValue>(&nested).unwrap(),
            ConstValue::List(list)
        );
        assert_eq!(
            json::from_str::<Value>(text).unwrap(),
            expected.clone().into_value().unwrap()
        );
        // As JSON that is there, and as what a type of the application has in it.
        let rendered = Rendered::from_json(text).unwrap();
        assert_eq!(rendered.to_value().unwrap(), expected);
        assert_eq!(
            from_value::<ConstValue>(expected.clone()).unwrap(),
            expected
        );
        let written = json::to_string(&expected).unwrap();
        assert_eq!(json::from_str::<ConstValue>(&written).unwrap(), expected);
        assert_eq!(to_value(&expected).unwrap(), expected);

        let variables: Variables = json::from_str(&format!(r#"{{"v":{text}}}"#)).unwrap();
        assert_eq!(variables[&Name::new("v")], expected);
        assert!(json::from_str::<Number>(text).is_err());
        assert!(from_value::<Number>(expected).is_err());
    }
    assert_eq!(json::from_str::<Number>("12").unwrap(), 12.into());
}

#[cfg(feature = "serde_json")]
#[test]
fn also_from_a_value_of_serde_json() {
    let json = serde_json::json!({ KEY: "12", });
    assert_eq!(
        ConstValue::from_json(json.clone()).unwrap(),
        object("12".into())
    );
    assert_eq!(object("12".into()).into_json().unwrap(), json);
    assert_eq!(Variables::from_json(json).len(), 1);
}

/// It is the name of the struct that says so, and not that of a field.
#[test]
fn a_struct_stays_an_object() {
    #[derive(Serialize)]
    struct Written {
        #[serde(rename = "$serde_json::private::Number")]
        number: &'static str,
        other: i32,
    }
    let expected = [(KEY, ConstValue::from("12")), ("other", 1.into())];
    assert_eq!(
        to_value(Written {
            number: "12",
            other: 1
        })
        .unwrap(),
        ConstValue::Object(
            expected
                .into_iter()
                .map(|(name, value)| (Name::new(name), value))
                .collect()
        )
    );
}

/// The keys of a value can be read as a type with a string in it, as those of JSON can.
#[test]
fn keys_can_have_a_type() {
    #[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
    struct Id(String);
    let value: ConstValue = json::from_str(r#"{"a":1}"#).unwrap();
    let map: std::collections::BTreeMap<Id, i32> = from_value(value).unwrap();
    assert_eq!(map.into_iter().collect::<Vec<_>>(), [(Id("a".into()), 1)]);
}
