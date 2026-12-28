// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a schema says about how requests are checked.

use crate::parser::ItemBudget;

/// Validation mode
#[derive(Copy, Clone, Debug)]
pub enum ValidationMode {
    /// Execute all validation rules.
    Strict,

    /// The executor itself also has error handling, so it can improve
    /// performance, but it can lose some error messages.
    Fast,
}

/// How many errors a response has of the validation at most, unless the schema
/// says otherwise. Without a limit there can be one for each pair of an operation
/// and a fragment.
pub(crate) const MAX_ERRORS: usize = 100;

/// How many steps the comparison of fields takes at most, unless the schema says
/// otherwise. A document takes a few for each selection.
pub(crate) const MAX_COMPARISONS: usize = 1_000_000;

/// How many selections an operation has at most with its fragments written out,
/// unless the schema says otherwise. How a field is resolved is worked out for each
/// place it is asked for in, so this bounds the time and the memory of that.
const MAX_SELECTIONS: usize = 250_000;

/// How many items a document has at most, or those of a batch together, unless the schema
/// says otherwise.
const MAX_DOCUMENT_ITEMS: usize = ItemBudget::DEFAULT;

/// How many lists of an introspection query are in each other at most, unless the
/// schema says otherwise. See [`Walk::introspection_lists`].
const MAX_INTROSPECTION_DEPTH: usize = 2;

/// How many directives there are in one place at most, unless the schema says
/// otherwise.
const MAX_DIRECTIVES: usize = 32;

/// How many custom directives of fields run inside of each other at most, unless the
/// schema says otherwise. Each polls what it is around, so they are on the stack
/// together. Without optimizations 32 levels of nested lists, with an extension that is
/// told of each and with 64 of these that do nothing, take about 0.9 MiB on a static
/// schema, of the 2 MiB of a thread. `tests/stack_size.rs` and `tests/stack_depth.rs`
/// hold the limits.
const MAX_NESTED_DIRECTIVES: usize = 64;

/// How many errors of fields a response has at most, unless the schema says
/// otherwise. There can be one for each field in each item of a list.
const MAX_EXECUTION_ERRORS: usize = 100_000;

/// How long a response is at most, unless the schema says otherwise.
const MAX_RESPONSE_BYTES: usize = 256 * 1024 * 1024;

/// How many input values a request reads at most without its own, unless the schema
/// says otherwise. One takes up to 64 bytes while a field runs, and 4 in a list of
/// `i32`. A list of 1,000 ids to filter by for each of 10,000 objects is as many.
const MAX_INPUT_VALUES: usize = 10_000_000;

/// The limits of a schema.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Limits {
    pub(crate) errors: usize,
    pub(crate) comparisons: usize,
    pub(crate) recursive_depth: usize,
    pub(crate) selections: usize,
    pub(crate) document_items: usize,
    pub(crate) introspection_depth: usize,
    pub(crate) execution_errors: usize,
    pub(crate) input_values: usize,
    pub(crate) response_bytes: usize,
    pub(crate) directives: usize,
    pub(crate) nested_directives: usize,
    pub(crate) aliases: Option<usize>,
    pub(crate) complexity: Option<usize>,
    pub(crate) depth: Option<usize>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            errors: MAX_ERRORS,
            comparisons: MAX_COMPARISONS,
            recursive_depth: 32,
            selections: MAX_SELECTIONS,
            document_items: MAX_DOCUMENT_ITEMS,
            introspection_depth: MAX_INTROSPECTION_DEPTH,
            execution_errors: MAX_EXECUTION_ERRORS,
            input_values: MAX_INPUT_VALUES,
            response_bytes: MAX_RESPONSE_BYTES,
            directives: MAX_DIRECTIVES,
            nested_directives: MAX_NESTED_DIRECTIVES,
            aliases: None,
            complexity: None,
            depth: None,
        }
    }
}
