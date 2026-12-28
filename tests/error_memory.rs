// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much memory a response takes for each of its errors. On its own, since it counts
//! every allocation of a thread.

#![cfg(feature = "resolvers")]

#[allow(dead_code)]
#[path = "support/counting.rs"]
mod counting;

use counting::Start;
use futures_util::FutureExt;
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Error, Object, PathSegment, Pos, Result, Schema, ServerError,
};

const ERRORS: usize = 10_000;

struct Row;

#[Object]
impl Row {
    async fn fails(&self) -> Result<Option<i32>> {
        Err(Error::new("not there"))
    }

    async fn next(&self) -> Row {
        Row
    }
}

struct Query;

#[Object]
impl Query {
    async fn rows(&self) -> Vec<Row> {
        (0..ERRORS).map(|_| Row).collect()
    }
}

#[test]
fn an_error_takes_little_memory() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    // The segments of the path that follow the index, and the bytes for each error.
    for (query, names, most) in [
        ("{ rows { fails } }", &["fails"][..], 250),
        (
            "{ rows { next { next { fails } } } }",
            &["next", "next", "fails"],
            310,
        ),
    ] {
        let start = Start::now();
        let response = schema.execute(query).now_or_never().unwrap();
        let kept = start.cost().kept;
        assert_eq!(response.errors.len(), ERRORS);
        for (at, error) in response.errors.iter().enumerate() {
            let mut path = vec![PathSegment::Field("rows".into()), PathSegment::Index(at)];
            path.extend(names.iter().map(|name| PathSegment::Field((*name).into())));
            let column = u32::try_from(query.find("fails").unwrap() + 1).unwrap();
            assert_eq!(error.message, "not there");
            assert_eq!(error.path(), path);
            assert_eq!(error.locations(), [Pos { line: 1, column }]);
        }
        let each = kept / ERRORS as i64;
        println!("{query}: {each}");
        assert!(each <= most, "{query}: {each}");
    }
}

#[test]
fn the_errors_are_not_copied_to_the_response() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let start = Start::now();
    let response = schema.execute("{ rows { fails } }").now_or_never().unwrap();
    let cost = start.cost();
    assert_eq!(response.errors.len(), ERRORS);
    // A copy is there at the same time as what it is a copy of.
    let more = (cost.peak - cost.kept) / ERRORS as i64;
    assert!(more < size_of::<ServerError>() as i64, "{more}");
}

#[test]
fn the_path_of_an_error_is_allocated_once() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let allocations = |query: &str| {
        let start = Start::now();
        let response = schema.execute(query).now_or_never().unwrap();
        let allocations = start.cost().allocations;
        assert_eq!(response.errors.len(), ERRORS);
        allocations as f64 / ERRORS as f64
    };
    // Each of the two more segments has its name.
    let (short, long) = (
        allocations("{ rows { fails } }"),
        allocations("{ rows { next { next { fails } } } }"),
    );
    assert!((long - short - 2.0).abs() < 0.1, "{short} {long}");
    assert!(short < 7.5, "{short}");
}

#[test]
fn errors_are_written_into_room_for_them() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ rows { fails } }").now_or_never().unwrap();
    let start = Start::now();
    let text = response.to_json();
    let cost = start.cost();
    // The room for the data, and then that for all of it, with little more than it takes.
    assert_eq!(cost.allocations, 2);
    assert!(cost.peak as usize <= text.len() * 5 / 4, "{}", cost.peak);
    // The data is put after the errors there.
    let start = Start::now();
    assert_eq!(response.into_json_text(), text);
    let allocations = start.cost().allocations;
    assert!(allocations <= 4, "{allocations}");
}
