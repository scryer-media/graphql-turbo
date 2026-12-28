// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much a document allocates. On its own, since it counts every allocation
//! of a thread.

mod large;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use graphql_turbo_parser::{ItemBudget, parse_query, parse_query_within, parse_schema};

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
    static LIVE: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call goes on to the allocator of the system as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        BYTES.set(BYTES.get() + layout.size());
        LIVE.set(LIVE.get().wrapping_add(layout.size()));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        LIVE.set(LIVE.get().wrapping_sub(layout.size()));
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The allocations it takes to read a document, their bytes, and how many of
/// them the document keeps.
fn count<T>(read: impl FnOnce() -> T) -> (usize, usize, usize) {
    let before = (ALLOCATIONS.get(), BYTES.get(), LIVE.get());
    let document = read();
    let counts = (
        ALLOCATIONS.get() - before.0,
        BYTES.get() - before.1,
        LIVE.get().wrapping_sub(before.2),
    );
    drop(document);
    counts
}

/// How often the parts of a large document come again.
const PARTS: usize = 2_000;

/// One part is 24 nodes: 9 selections, 6 arguments, 8 values and a directive.
///
/// Its 11 allocations are its 7 lists, 2 for the map of the input object, the
/// text and the alias, which no other part has.
#[test]
fn a_query_allocates_once_for_each_list_text_and_new_name() {
    let query = large::query("\"some text\"");
    let (allocations, bytes, kept) = count(|| parse_query(&query).unwrap());
    println!(
        "{} bytes: {allocations} allocations, {bytes} bytes, {kept} kept",
        query.len()
    );
    assert!(allocations <= 11 * PARTS + 500, "{allocations}");
    assert!(kept <= 2_500 * PARTS, "{kept}");
}

/// One part is 24 nodes: 3 types, 5 fields, 3 enum values, 2 arguments, 2
/// directives with an argument each and the 7 types of what has one.
#[test]
fn a_schema_allocates_once_for_each_list_text_and_new_name() {
    let schema = large::schema();
    let (allocations, bytes, kept) = count(|| parse_schema(&schema).unwrap());
    println!(
        "{} bytes: {allocations} allocations, {bytes} bytes, {kept} kept",
        schema.len()
    );
    assert!(allocations <= 22 * PARTS + 100, "{allocations}");
    assert!(kept <= 2_800 * PARTS, "{kept}");
}

/// Nothing is allocated for what comes after the last item that there may be. The text
/// is a hundred times as long.
#[test]
fn a_document_with_too_many_items_takes_no_memory_for_them() {
    let list =
        |open: &str, item: &str, close: &str| format!("{open}{}{close}", item.repeat(100_000));
    for query in [
        list("{", "a ", "}"),
        list("{", "...{a} ", "}"),
        list("{a(", "b:1 ", ")}"),
        list("{a(b:[", "1 ", "])}"),
        list("{a(b:{", "c:1 ", "})}"),
        list("{a ", "@b ", "}"),
        list("query(", "$v:A ", "){a}"),
        list("query($v:A=[", "1 ", "]){a}"),
        list("query($v:A ", "@b ", "){a}"),
    ] {
        let mut budget = ItemBudget::new(1000);
        let (_, bytes, _) = count(|| parse_query_within(&query, &mut budget).unwrap_err());
        // The list grows to 1,024 items of at most 256 bytes, in steps.
        assert!(bytes <= 2 * 1024 * 256, "{}: {bytes}", &query[..12]);
    }
}
