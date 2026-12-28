// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a schema says about how requests are checked.

use crate::{
    ErrorCode, LimitKind, Pos, ServerError,
    int_width::InputRules,
    parser::{self, ItemBudget},
    registry::SchemaError,
};

/// Validation mode
#[derive(Copy, Clone, Debug)]
pub enum ValidationMode {
    /// Execute all validation rules.
    Strict,

    /// The executor itself also has error handling, so it can improve
    /// performance, but it can lose some error messages.
    Fast,
}

/// Which limits a request is held to.
///
/// ```
/// use graphql_turbo::LimitMode;
///
/// assert_eq!(LimitMode::default(), LimitMode::Strict);
/// ```
#[derive(Copy, Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum LimitMode {
    /// Those of the schema: what its setters say, and the default of each other one.
    #[default]
    Strict,

    /// The largest with which no single request ends the process: none of them overflows
    /// the stack or runs out of memory. Many requests at once still can.
    SafeMax,
}

/// One of something for each [`LimitMode`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PerMode<T> {
    strict: T,
    safe_max: T,
}

impl<T> PerMode<T> {
    pub(crate) const fn of(&self, mode: LimitMode) -> &T {
        match mode {
            LimitMode::Strict => &self.strict,
            LimitMode::SafeMax => &self.safe_max,
        }
    }

    pub(crate) const fn of_mut(&mut self, mode: LimitMode) -> &mut T {
        match mode {
            LimitMode::Strict => &mut self.strict,
            LimitMode::SafeMax => &mut self.safe_max,
        }
    }

    pub(crate) fn map<U>(self, mut f: impl FnMut(T) -> U) -> PerMode<U> {
        PerMode {
            strict: f(self.strict),
            safe_max: f(self.safe_max),
        }
    }
}

/// How many errors a response has of the validation at most, unless the schema
/// says otherwise. Without a limit there can be one for each pair of an operation
/// and a fragment.
pub(crate) const MAX_ERRORS: usize = 100;

/// How many steps the comparison of fields takes at most, unless the schema says
/// otherwise. A document takes a few for each selection.
pub(crate) const MAX_COMPARISONS: usize = 1_000_000;

/// How many fields are in each other at most besides the last one, unless the schema says
/// otherwise. Each is polled by the one that it is in, so they are on the stack together
/// while the last one runs, with what the extensions have there for each.
const MAX_RECURSIVE_DEPTH: usize = 32;

/// How many selection sets are in each other at most, of fields and of fragments, unless
/// the schema says otherwise. A client that has a fragment for each of its components
/// gets to several times the fields.
const MAX_NESTED_SELECTIONS: usize = 128;

/// The most that a schema can say for the fields. What they take on the stack is known, but
/// not how much of it a thread has. If it grows, this bounds what the paths of errors take.
const MOST_RECURSIVE_DEPTH: usize = if parser::STACK_GROWS {
    256
} else {
    MAX_RECURSIVE_DEPTH
};

/// The most that a schema can say for all selection sets, which is as deep as the parser
/// goes.
const MOST_NESTED_SELECTIONS: usize = parser::MAX_NESTED_SELECTIONS;

/// How many selections an operation has at most with its fragments written out,
/// unless the schema says otherwise. How a field is resolved is worked out for each
/// place it is asked for in, so this bounds the time and the memory of that.
const MAX_SELECTIONS: usize = 50_000;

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
/// schema, of the 2 MiB of a thread. An argument as deep as JSON can be takes up to
/// 1.6 MiB, whatever the limits are. `tests/stack_size.rs` and `tests/stack_depth.rs`
/// hold the limits.
const MAX_NESTED_DIRECTIVES: usize = 64;

/// How many errors of fields a response has at most, unless the schema says
/// otherwise. There can be one for each field in each item of a list.
const MAX_EXECUTION_ERRORS: usize = 10_000;

/// How long a response is at most, unless the schema says otherwise.
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// How many input values a request reads at most without its own, unless the schema
/// says otherwise. One takes up to 64 bytes while a field runs, and 4 in a list of
/// `i32`. What is read into a Rust type that takes more counts for each 64 bytes of it.
/// A list of 1,000 ids to filter by for each of 250 objects is as many.
const MAX_INPUT_VALUES: usize = 250_000;

/// How many fields and items of a request wait at once, or of a batch of them, unless the
/// schema says otherwise. Items of lists and fields of objects that come after them are
/// not begun before some of these are there. Each list and each object has one that waits
/// even so, or it would not go on.
const MAX_WAITING: usize = 2 * 1024;

/// How much memory the objects that wait have before no others are begun next to them, and
/// those that go on do with less. An object with twenty fields takes about 2 KiB until all
/// of them are there, so this is for as many as may wait and all but the deepest of what
/// these are in.
const MAX_HELD: usize = 128 * 1024 * 1024;

/// The most memory that a request takes for no other reason than that others like it took
/// as much, beyond what it has in its response so far. There is no more than a little
/// for each object of a query, but a short query can have thousands of them.
const MAX_AHEAD: usize = 1024 * 1024;

/// How many selections the resolvers of a request look at before it counts. A thousand
/// objects that each look at a thousand are as many.
const MAX_LOOKED_AT: u32 = 1024 * 1024;

/// How much of a document of any size the validation may go through for all of its
/// operations.
const MIN_WALKED: usize = 1_000_000;

/// How often it may go through each thing in a larger one beyond that.
const WALKED_PER_ENTRY: usize = 8;

/// The limits of a schema.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Limits {
    pub(crate) errors: usize,
    pub(crate) comparisons: usize,
    pub(crate) recursive_depth: usize,
    pub(crate) nested_selections: usize,
    pub(crate) selections: usize,
    pub(crate) document_items: usize,
    pub(crate) introspection_depth: usize,
    pub(crate) execution_errors: usize,
    pub(crate) input_values: usize,
    pub(crate) response_bytes: usize,
    pub(crate) directives: usize,
    pub(crate) nested_directives: usize,
    pub(crate) waiting: usize,
    pub(crate) held: usize,
    pub(crate) ahead: usize,
    pub(crate) looked_at: u32,
    pub(crate) walk_least: usize,
    pub(crate) walk_per_entry: usize,
    pub(crate) aliases: Option<usize>,
    pub(crate) complexity: Option<usize>,
    pub(crate) depth: Option<usize>,
    /// What a scalar goes by while it is parsed.
    pub(crate) input: InputRules,
}

impl Limits {
    /// The most that a response may be told to have. No text in memory is longer.
    pub(crate) const MOST_BYTES: usize = usize::MAX / 2;

    /// Those of a schema without any of the setters. They are chosen to keep what the
    /// library holds for one request near 256 MiB, without what the resolvers hold.
    pub(crate) const DEFAULT: Self = Self {
        errors: MAX_ERRORS,
        comparisons: MAX_COMPARISONS,
        recursive_depth: MAX_RECURSIVE_DEPTH,
        nested_selections: MAX_NESTED_SELECTIONS,
        selections: MAX_SELECTIONS,
        document_items: MAX_DOCUMENT_ITEMS,
        introspection_depth: MAX_INTROSPECTION_DEPTH,
        execution_errors: MAX_EXECUTION_ERRORS,
        input_values: MAX_INPUT_VALUES,
        response_bytes: MAX_RESPONSE_BYTES,
        directives: MAX_DIRECTIVES,
        nested_directives: MAX_NESTED_DIRECTIVES,
        waiting: MAX_WAITING,
        held: MAX_HELD,
        ahead: MAX_AHEAD,
        looked_at: MAX_LOOKED_AT,
        walk_least: MIN_WALKED,
        walk_per_entry: WALKED_PER_ENTRY,
        aliases: None,
        complexity: None,
        depth: None,
        input: InputRules::DEFAULT,
    };

    /// The largest with which no single request ends the process, or the default of those
    /// that would be less than it. How much memory a request takes that uses one of them up is
    /// being measured again. What is said of one item is with optimizations on a 64-bit
    /// target.
    pub(crate) const SAFE_MAX: Self = Self {
        // An error takes up to 3 KiB with what it is about.
        errors: 100_000,
        // What is remembered of 10,000,000 steps takes little, and they take some
        // tenths of a second.
        comparisons: 10_000_000,
        // The default. Each level takes up to 28 KiB of the stack without optimizations, and
        // 32 of them with all directives half of the 2 MiB of a thread.
        recursive_depth: MAX_RECURSIVE_DEPTH,
        // The default. The levels of fragments are not there any more when a field runs, but
        // while the document is read and checked: up to 7.4 KiB each without optimizations.
        nested_selections: MAX_NESTED_SELECTIONS,
        // How a selection is resolved takes up to 450 bytes. It counts for each type of the
        // objects that it is on.
        selections: 500_000,
        // An item takes up to 500 bytes in the document and to check it.
        document_items: 1_000_000,
        // Only the response gets longer, and `response_bytes` ends that. The levels are
        // some of `recursive_depth`.
        introspection_depth: usize::MAX,
        // One with a path of 32 levels takes up to 2.9 KiB.
        execution_errors: 500_000,
        // A value takes up to 180 bytes in a list of short JSON lists, and 290 in lists that
        // have nothing but another list.
        input_values: 10_000_000,
        // The text takes up to twice its length while it grows. What waits to be a part of
        // it comes on top.
        response_bytes: 256 * 1024 * 1024,
        // They are some of `document_items`, and checked in one pass. `nested_directives`
        // is for those that run inside of each other.
        directives: usize::MAX,
        // The default. They are on the stack together with the levels.
        nested_directives: MAX_NESTED_DIRECTIVES,
        // These have no setter, or refuse nothing.
        waiting: MAX_WAITING,
        held: MAX_HELD,
        ahead: MAX_AHEAD,
        looked_at: MAX_LOOKED_AT,
        walk_least: MIN_WALKED,
        walk_per_entry: WALKED_PER_ENTRY,
        // These bound what a request asks for, not what it takes: that is what the others
        // are for.
        aliases: None,
        complexity: None,
        depth: None,
        // Those of one value. The text of a number has what it stands for counted by
        // `input_values`, also where an exponent makes it longer, and bytes take less than
        // their text.
        input: InputRules::SAFE_MAX,
    };

    /// The larger of each limit and [`Self::SAFE_MAX`]. What only says how a request is
    /// worked on stays as it is.
    pub(crate) const fn or_safe_max(self) -> Self {
        const fn larger(one: usize, other: usize) -> usize {
            if one > other { one } else { other }
        }

        let Self {
            errors,
            comparisons,
            recursive_depth,
            nested_selections,
            selections,
            document_items,
            introspection_depth,
            execution_errors,
            input_values,
            response_bytes,
            directives,
            nested_directives,
            waiting,
            held,
            ahead,
            looked_at,
            walk_least,
            walk_per_entry,
            // No number is larger than none.
            aliases: _,
            complexity: _,
            depth: _,
            input,
        } = self;
        let safe = Self::SAFE_MAX;
        Self {
            errors: larger(errors, safe.errors),
            comparisons: larger(comparisons, safe.comparisons),
            recursive_depth: larger(recursive_depth, safe.recursive_depth),
            nested_selections: larger(nested_selections, safe.nested_selections),
            selections: larger(selections, safe.selections),
            document_items: larger(document_items, safe.document_items),
            introspection_depth: larger(introspection_depth, safe.introspection_depth),
            execution_errors: larger(execution_errors, safe.execution_errors),
            input_values: larger(input_values, safe.input_values),
            response_bytes: larger(response_bytes, safe.response_bytes),
            directives: larger(directives, safe.directives),
            nested_directives: larger(nested_directives, safe.nested_directives),
            waiting,
            held,
            ahead,
            looked_at,
            walk_least,
            walk_per_entry,
            aliases: safe.aliases,
            complexity: safe.complexity,
            depth: safe.depth,
            input: input.or_safe_max(),
        }
    }

    /// Those of a schema whose setters say these.
    pub(crate) const fn by_mode(self) -> PerMode<Self> {
        PerMode {
            strict: self,
            safe_max: self.or_safe_max(),
        }
    }

    /// Whether the stack is enough for what the setters allow.
    ///
    /// # Errors
    ///
    /// Returns the first limit that is larger than it can be.
    pub(crate) const fn check_nesting(&self) -> Result<(), SchemaError> {
        if self.recursive_depth > MOST_RECURSIVE_DEPTH {
            return Err(SchemaError::LimitTooLarge {
                limit: LimitKind::RecursiveDepth,
                value: self.recursive_depth,
                most: MOST_RECURSIVE_DEPTH,
            });
        }
        if self.nested_selections > MOST_NESTED_SELECTIONS {
            return Err(SchemaError::LimitTooLarge {
                limit: LimitKind::NestedSelections,
                value: self.nested_selections,
                most: MOST_NESTED_SELECTIONS,
            });
        }
        Ok(())
    }

    /// How deep the parser goes into the selection sets of one definition. It is the same
    /// for each mode, as a document that was parsed for one is kept for the other. The walk
    /// of the operation holds it to the limit itself.
    pub(crate) const fn parsed_nesting(&self) -> usize {
        let safe = Self::SAFE_MAX.nested_selections;
        if self.nested_selections > safe {
            self.nested_selections
        } else {
            safe
        }
    }

    /// The number for one of the limits, or `None` if there is no such limit.
    pub(crate) const fn of(&self, kind: LimitKind) -> Option<usize> {
        Some(match kind {
            LimitKind::Complexity => return self.complexity,
            LimitKind::Depth => return self.depth,
            LimitKind::Aliases => return self.aliases,
            LimitKind::RecursiveDepth => self.recursive_depth,
            LimitKind::NestedSelections => self.nested_selections,
            LimitKind::Selections => self.selections,
            LimitKind::DocumentItems => self.document_items,
            LimitKind::Directives => self.directives,
            LimitKind::NestedDirectives => self.nested_directives,
            LimitKind::IntrospectionDepth => self.introspection_depth,
            LimitKind::FieldComparisons => self.comparisons,
            LimitKind::ValidationErrors => self.errors,
            LimitKind::InputValues => self.input_values,
            LimitKind::ExecutionErrors => self.execution_errors,
            LimitKind::ResponseBytes => self.response_bytes,
        })
    }

    /// The error for something that is past the limit its `code` is about, see
    /// [`ServerError::past_limit`].
    #[cold]
    pub(crate) fn refuse(
        &self,
        code: ErrorCode,
        message: impl Into<String>,
        pos: Option<Pos>,
        actual: Option<usize>,
    ) -> ServerError {
        let limit = code.limit_kind().and_then(|kind| self.of(kind));
        ServerError::past_limit(code, message, pos, limit, actual)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
