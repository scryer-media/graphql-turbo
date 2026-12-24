//! How fast documents are read. Run it with
//! `cargo nextest run --release -p graphql-turbo-parser --run-ignored only --no-capture speed`.

use std::{
    fmt::Write,
    hint::black_box,
    time::{Duration, Instant},
};

use graphql_turbo_parser::{parse_query, parse_schema};

fn query(string: &str) -> String {
    let mut query = String::from("query Large($first: Int! = 10, $filter: [Filter!]) {\n");
    for at in 0..2_000 {
        writeln!(
            query,
            "  item{at}: item(id: {at}, filter: $filter, text: {string}) @include(if: true) {{\n    \
             id\n    name\n    ...Details\n    children(first: $first, order: {{by: NAME, down: false}}) {{\n      \
             id\n      total\n    }}\n    ... on Movie {{ year }}\n  }}"
        )
        .unwrap();
    }
    query.push_str("}\nfragment Details on Item { id createdAt updatedAt }\n");
    query
}

fn schema() -> String {
    let mut schema = String::from("schema { query: Type0 }\n");
    for at in 0..2_000 {
        writeln!(
            schema,
            "\"\"\"\nType number {at}.\n\nWith a second paragraph.\n\"\"\"\ntype Type{at} implements Node @key(fields: \"id\") {{\n  \
             id: ID!\n  \"The name of it\"\n  name: String\n  items(first: Int = 10, after: String): [Type{at}!]! @deprecated(reason: \"No\")\n}}\n\
             enum Enum{at} {{ ONE TWO THREE }}\ninput Input{at} {{ one: Int! = 1, two: [String!] }}"
        )
        .unwrap();
    }
    schema
}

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
