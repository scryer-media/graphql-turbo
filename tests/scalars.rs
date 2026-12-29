// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The page of the book about the scalars says what the schema says.

#![cfg(all(
    feature = "big-numbers",
    feature = "chrono",
    feature = "chrono-tz",
    feature = "decimal",
    feature = "jiff",
    feature = "multipart",
    feature = "serde_json",
    feature = "string_number",
    feature = "time",
    feature = "url"
))]

use std::collections::BTreeMap;

use graphql_turbo::{types::StringNumber, *};

struct Query;

#[Object]
#[allow(clippy::too_many_arguments, unused_variables)]
impl Query {
    async fn native(
        &self,
        a: DateTime,
        b: Date,
        c: LocalTime,
        d: Duration,
        e: Uuid,
        f: Long,
        g: Bytes,
        h: Json<Value>,
        i: BTreeMap<String, i32>,
        j: char,
        k: std::net::IpAddr,
    ) -> bool {
        true
    }

    async fn of_features(
        &self,
        a: BigInt,
        b: BigDecimal,
        c: rust_decimal::Decimal,
        d: chrono::NaiveDateTime,
        e: time::PrimitiveDateTime,
        l: jiff::civil::DateTime,
        f: jiff::ZonedDateTime,
        g: jiff::Span,
        h: chrono_tz::Tz,
        i: url::Url,
        j: StringNumber<i32>,
        k: Upload,
    ) -> bool {
        true
    }
}

/// The rows of the tables of scalars.
fn rows(page: &str) -> impl Iterator<Item = Vec<&str>> {
    let rows = page.lines().filter_map(|line| line.strip_prefix("| `"));
    let rows = rows.map(|row| row.split(" | ").collect::<Vec<_>>());
    // The table about the types of Rust, and those of the errors, have fewer.
    rows.filter(|cells| cells.len() >= 4)
}

/// The scalars and their `@specifiedBy`, or `—`.
fn of_page(page: &str) -> BTreeMap<String, String> {
    rows(page)
        .map(|cells| {
            let name = cells[0].trim_end_matches('`');
            let link = cells[3].trim_end_matches(" |");
            let url = link.split_once("](").map_or(link, |(_, url)| url);
            (name.to_owned(), url.trim_end_matches(')').to_owned())
        })
        .collect()
}

#[test]
fn the_book_has_every_scalar() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    let scalars = sdl.lines().filter_map(|line| line.strip_prefix("scalar "));
    let expected: BTreeMap<String, String> = scalars
        .map(|scalar| match scalar.split_once(" @specifiedBy(url: \"") {
            Some((name, url)) => (name.into(), url.trim_end_matches("\")").into()),
            None => (scalar.into(), "—".into()),
        })
        .collect();
    assert_eq!(expected.len(), 21);
    assert_eq!(
        of_page(include_str!("../docs/src/content/docs/scalars.md")),
        expected
    );
    assert_eq!(
        of_page(include_str!("../docs/src/content/docs/zh-cn/scalars.md")),
        expected
    );
}

/// Reads the first example of a scalar, and writes it again.
#[track_caller]
fn check<T: InputType>(page: &str) {
    let name = T::type_name();
    let row = rows(page).find(|row| row[0].trim_end_matches('`') == name);
    let example = row.unwrap()[1].split('`').nth(1).unwrap();
    let example: Value = serde_json::from_str(example).unwrap();
    let Ok(value) = T::parse(Some(example.clone())) else {
        panic!("{example} is no {name}");
    };
    assert_eq!(value.to_value().unwrap(), example, "{name}");
}

#[test]
fn the_examples_are_written_as_they_are_read() {
    for page in [
        include_str!("../docs/src/content/docs/scalars.md"),
        include_str!("../docs/src/content/docs/zh-cn/scalars.md"),
    ] {
        check::<DateTime>(page);
        check::<Date>(page);
        check::<LocalTime>(page);
        check::<Duration>(page);
        check::<Uuid>(page);
        check::<Long>(page);
        check::<Bytes>(page);
        check::<Json<Value>>(page);
        check::<BTreeMap<String, i32>>(page);
        check::<char>(page);
        check::<std::net::IpAddr>(page);
        check::<BigInt>(page);
        check::<BigDecimal>(page);
        check::<rust_decimal::Decimal>(page);
        check::<chrono::NaiveDateTime>(page);
        check::<time::PrimitiveDateTime>(page);
        check::<jiff::civil::DateTime>(page);
        check::<jiff::ZonedDateTime>(page);
        check::<jiff::Span>(page);
        check::<chrono_tz::Tz>(page);
        check::<url::Url>(page);
        check::<StringNumber<i32>>(page);
    }
}
