// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many items a document has.

use graphql_turbo::parser::{ItemBudget, parse_query_within};

/// `limit_input_values` allows a value more for each of them.
pub fn items(query: &str) -> usize {
    let mut budget = ItemBudget::new(ItemBudget::DEFAULT);
    parse_query_within(query, &mut budget, 128).unwrap();
    ItemBudget::DEFAULT - budget.left()
}
