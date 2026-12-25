// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How fast documents are read. Run it with
//! `cargo nextest run --release -p graphql-turbo-parser --run-ignored only --no-capture speed`.

mod large;

use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use graphql_turbo_parser::{parse_query, parse_schema};
use large::{query, schema};

fn measure(case: &str, text: &str, read: impl Fn(&str)) {
    let mut best = Duration::MAX;
    for _ in 0..40 {
        let start = Instant::now();
        read(black_box(text));
        best = best.min(start.elapsed());
    }
    let rate = text.len() as f64 / best.as_secs_f64() / 1e6;
    println!(
        "{case}: {} KB in {best:?}, {rate:.0} MB/s",
        text.len() / 1000
    );
}

#[test]
#[ignore = "measures time, which only means something in a release build"]
fn speed() {
    let read_query = |text: &str| drop(black_box(parse_query(text).unwrap()));
    measure("query", &query("\"some text\""), read_query);
    measure(
        "query with escapes",
        &query(r#""some \"text\"""#),
        read_query,
    );
    measure("schema", &schema(), |text| {
        drop(black_box(parse_schema(text).unwrap()))
    });
}
