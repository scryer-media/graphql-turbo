// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A document has so many items at most, which are counted before they are read.

use graphql_turbo_parser::*;

/// The error of an item at a column of the only line.
fn too_many(column: u32) -> Error {
    Error::TooManyItems {
        pos: Pos { line: 1, column },
    }
}

/// The number of items, and the column of the last of them.
#[track_caller]
fn check(query: &str, items: usize, last: u32) {
    let mut budget = ItemBudget::new(items + 3);
    parse_query_within(query, &mut budget, MAX_NESTED_SELECTIONS).unwrap();
    assert_eq!(budget.left(), 3, "{query}");
    let mut budget = ItemBudget::new(items - 1);
    let error = parse_query_within(query, &mut budget, MAX_NESTED_SELECTIONS).unwrap_err();
    assert_eq!(error, too_many(last), "{query}");
    assert_eq!(budget.left(), 0);
}

#[test]
fn every_kind_of_item_counts() {
    // The operation and its field.
    check("{a}", 2, 2);
    check("{a a a}", 4, 6);
    check("{a{b}}", 3, 4);
    check("{a ...F} fragment F on A{b}", 5, 26);
    check("{...{a} ... on A{b}}", 5, 18);
    check("query A{a} query B{b}", 4, 20);
    // The argument, and the items of its value.
    check("{a(b:1)}", 3, 4);
    check("{a(b:[])}", 3, 4);
    check("{a(b:[1 2 3])}", 6, 11);
    check("{a(b:[[1][2]])}", 7, 11);
    check("{a(b:{c:1 d:{e:2}})}", 6, 14);
    check("{a @b @c(d:1)}", 5, 10);
    check("{...F @b}", 3, 7);
    check("query($v:Int $w:Int=1){a}", 4, 24);
    check("query($v:[[A]]=[1 2] @b(c:3)){a}", 9, 31);
}

#[test]
fn a_document_has_so_many_items() {
    let fields = |count: usize| format!("{{{}}}", "a ".repeat(count));
    let document = parse_query(fields(ItemBudget::DEFAULT - 1)).unwrap();
    drop(document);
    assert_eq!(
        parse_query(fields(ItemBudget::DEFAULT)).unwrap_err(),
        too_many(100_000)
    );
}

#[test]
fn a_schema_has_as_many_items_as_it_needs() {
    let values = "A ".repeat(ItemBudget::DEFAULT + 1);
    parse_schema(format!("directive @a(b: [E] = [{values}]) on FIELD")).unwrap();
    parse_const_value(format!("[{values}]")).unwrap();
}
