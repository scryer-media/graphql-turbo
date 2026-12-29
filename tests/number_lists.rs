// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Lists of numbers, which are written several at a time.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

/// The first `len` of numbers that begin again after these.
struct Lists {
    len: usize,
    values: Vec<i64>,
}

impl Lists {
    fn all(&self) -> impl Iterator<Item = i64> {
        self.values.iter().copied().cycle().take(self.len)
    }
}

#[Object]
impl Lists {
    async fn long(&self) -> Vec<i64> {
        self.all().collect()
    }

    async fn int(&self) -> Vec<i32> {
        self.all().map(|value| value as i32).collect()
    }

    async fn byte(&self) -> Vec<u8> {
        self.all().map(|value| value as u8).collect()
    }

    async fn unsigned(&self) -> Vec<u64> {
        self.all().map(|value| value as u64).collect()
    }

    /// The seventh is null, and each eleventh after it.
    async fn nullable(&self) -> Vec<Option<i64>> {
        let values = self.all().enumerate();
        values
            .map(|(at, value)| (at % 11 != 6).then_some(value))
            .collect()
    }

    async fn float(&self) -> Vec<f64> {
        self.all().map(|value| value as f64 / 2.0).collect()
    }
}

fn schema(
    len: usize,
    values: &[i64],
    width: IntWidth,
) -> Schema<Lists, EmptyMutation, EmptySubscription> {
    let values = values.to_vec();
    Schema::build(Lists { len, values }, EmptyMutation, EmptySubscription)
        .int_width(width)
        .finish()
        .unwrap()
}

/// The standard library says what the text of each number is.
fn list<T: ToString>(name: &str, values: impl Iterator<Item = T>) -> String {
    let values: Vec<String> = values.map(|value| value.to_string()).collect();
    format!(r#"{{"{name}":[{}]}}"#, values.join(","))
}

fn text(response: &Response) -> String {
    let mut text = Vec::new();
    response.data.write_json(&mut text);
    String::from_utf8(text).unwrap()
}

/// Small ones, ones of all lengths, and both, in turns that do not fit the eight.
const VALUES: [&[i64]; 3] = [
    &[0, 9, 10, 99, 100, 999, 1_000, 9_999, 5],
    &[-1, 12_345, 1_000_000_000, i64::MAX, 0, i64::MIN, 99_999_999],
    &[
        1,
        2,
        3,
        4,
        5,
        6,
        7,
        8,
        9,
        10,
        11,
        12,
        13,
        14,
        15,
        16,
        70_000,
        -8,
        5_000_000_000,
    ],
];

#[tokio::test]
async fn lists_of_every_length() {
    for values in VALUES {
        for len in (0..=200).step_by(if cfg!(miri) { 41 } else { 1 }) {
            let schema = schema(len, values, IntWidth::Bits64);
            let all = || values.iter().copied().cycle().take(len);
            let nullable = all().enumerate().map(|(at, value)| match at % 11 {
                6 => "null".to_owned(),
                _ => value.to_string(),
            });
            for (name, expected) in [
                ("long", list("long", all())),
                ("int", list("int", all().map(|value| value as i32))),
                ("byte", list("byte", all().map(|value| value as u8))),
                (
                    "unsigned",
                    list("unsigned", all().map(|value| value as u64)),
                ),
                ("nullable", list("nullable", nullable)),
            ] {
                let response = schema.execute(format!("{{ {name} }}")).await;
                assert_eq!(response.errors, [], "{name} {len}");
                assert_eq!(text(&response), expected);
            }
        }
    }
    let response = schema(10, &[3], IntWidth::Bits32)
        .execute("{ float }")
        .await;
    assert_eq!(
        text(&response),
        r#"{"float":[1.5,1.5,1.5,1.5,1.5,1.5,1.5,1.5,1.5,1.5]}"#
    );
}

/// An `Int` of 32 bits cannot be it, wherever it is.
#[tokio::test]
async fn a_number_that_is_too_large_is_an_error_at_its_place() {
    for place in 0..20 {
        let mut values = [7; 20];
        values[place] = 1 << 31;
        let schema = schema(20, &values, IntWidth::Bits32);
        for name in ["long", "unsigned"] {
            let response = schema.execute(format!("{{ {name} }}")).await;
            let [error] = &response.errors[..] else {
                panic!("{:?}", response.errors);
            };
            assert_eq!(
                error.path(),
                [PathSegment::Field(name.into()), PathSegment::Index(place)]
            );
        }
    }
}
