// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which values are equal, whatever they are held as.

#![cfg(feature = "json")]

use graphql_turbo_value::*;

fn rendered(json: &str) -> ConstValue {
    ConstValue::Rendered(Rendered::from_json(json).unwrap())
}

fn object(value: ConstValue) -> ConstValue {
    ConstValue::Object([(Name::new("a"), value)].into_iter().collect())
}

/// The values of a group are equal to each other and to nothing else.
#[test]
fn equality_is_an_equivalence() {
    let binary = || ConstValue::Binary(vec![1].into());
    let list = |value| ConstValue::List(vec![value]);
    let one = || list(ConstValue::from(1));
    let zero = |text: &str| ConstValue::Number(text.parse().unwrap());
    let groups = [
        vec![binary()],
        vec![rendered("[1]"), rendered(" [ 1 ] "), one()],
        vec![list(binary())],
        vec![list(rendered("[1]")), rendered("[[1]]"), list(one())],
        vec![object(binary())],
        vec![
            object(rendered("[1]")),
            rendered(r#"{"a":[1]}"#),
            object(one()),
        ],
        vec![
            rendered(r#""A""#),
            ConstValue::from("A"),
            ConstValue::Enum(Name::new("A")),
        ],
        vec![
            rendered("null"),
            rendered(" \t\r\n null\n"),
            ConstValue::Null,
        ],
        vec![
            rendered("true"),
            rendered("\ntrue "),
            ConstValue::Boolean(true),
        ],
        vec![
            rendered("false"),
            rendered("\tfalse"),
            ConstValue::Boolean(false),
        ],
        vec![
            rendered(r#""null""#),
            rendered("\r\"null\" "),
            ConstValue::from("null"),
        ],
        vec![rendered(r#""""#), ConstValue::from("")],
        vec![rendered("-1"), rendered(" -1\n"), ConstValue::from(-1)],
        vec![rendered("0"), zero("0")],
        vec![rendered("0.0"), rendered("-0.0"), zero("0.0"), zero("-0.0")],
        vec![rendered("1.0"), zero("1.0"), zero("1e0")],
        vec![rendered("1"), ConstValue::from(1)],
        vec![rendered("[]"), ConstValue::List(vec![])],
        vec![ConstValue::Binary(vec![].into())],
        vec![rendered("{}"), ConstValue::Object(Default::default())],
    ];
    for (at, group) in groups.iter().enumerate() {
        for (other_at, other) in groups.iter().enumerate() {
            for a in group {
                for b in other {
                    assert_eq!(a == b, at == other_at, "{a:?} {b:?}");
                }
            }
        }
    }
}

/// Whatever is held as text says that it is null as the tree does.
#[test]
fn null_is_told_from_the_text() {
    for json in ["null", " null", "null ", "\t\r\n null \n\r\t"] {
        assert!(rendered(json).is_null(), "{json:?}");
    }
    for json in [
        r#""null""#,
        "true",
        "false",
        "0",
        "-0.5",
        "[]",
        "[null]",
        "{}",
        r#"{"null":null}"#,
    ] {
        assert!(!rendered(json).is_null(), "{json:?}");
        assert!(!rendered(&format!(" {json}\n")).is_null(), "{json:?}");
    }
    assert!(ConstValue::Null.is_null());
    for value in [
        ConstValue::from("null"),
        ConstValue::Enum(Name::new("null")),
        ConstValue::Boolean(false),
        ConstValue::from(0),
        ConstValue::Binary(vec![].into()),
        ConstValue::List(vec![]),
        ConstValue::Object(Default::default()),
    ] {
        assert!(!value.is_null(), "{value:?}");
    }
}
