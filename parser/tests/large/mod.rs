// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Large documents to measure with.

use std::fmt::Write;

/// A query of 2,000 fields with what a field can have, and a `string` in each.
pub fn query(string: &str) -> String {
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

/// A schema of 6,001 definitions.
pub fn schema() -> String {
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
