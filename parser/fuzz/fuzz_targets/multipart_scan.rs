// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! The search for a delimiter, against one that looks at one place at a time.

use libfuzzer_sys::fuzz_target;

#[path = "../../../src/http/multipart_scan.rs"]
#[allow(dead_code)]
mod multipart_scan;

fn slow(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    (0..=haystack.len()).find(|at| haystack[*at..].starts_with(needle))
}

fuzz_target!(|data: &[u8]| {
    let [len, repeat, skip, data @ ..] = data else {
        return;
    };
    let (needle, rest) = data.split_at(usize::from(*len).min(data.len()));
    // Longer than a step, with whatever is in it, and at any alignment.
    let mut haystack = rest.repeat(1 + usize::from(repeat % 32));
    if repeat & 32 != 0 {
        // All but its last byte, and then all of it.
        haystack.extend_from_slice(&needle[..needle.len().saturating_sub(1)]);
        haystack.extend_from_slice(rest);
        haystack.extend_from_slice(needle);
    }
    let haystack = &haystack[usize::from(*skip).min(haystack.len())..];
    // An allocation of its own, so that a byte too much is noticed.
    let haystack = haystack.to_vec().into_boxed_slice();
    assert_eq!(
        multipart_scan::find(&haystack, needle),
        slow(&haystack, needle)
    );
});
