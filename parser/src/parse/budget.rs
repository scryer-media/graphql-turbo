// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

/// How many items documents may still have.
///
/// These are the definitions, selections, variables, arguments and directives, the items of
/// lists, the fields of input objects, and the lists of a type. One takes up to a few hundred
/// bytes, however short its text is, and is counted before it is read.
///
/// ```
/// use graphql_turbo_parser::{Error, ItemBudget, parse_query_within};
///
/// // The operation, its field, and the argument.
/// let mut budget = ItemBudget::new(5);
/// parse_query_within("{ user(id: 1) }", &mut budget).unwrap();
/// assert_eq!(budget.left(), 2);
/// let error = parse_query_within("{ user(id: 1) }", &mut budget).unwrap_err();
/// assert!(matches!(error, Error::TooManyItems { .. }));
/// ```
#[derive(Debug)]
pub struct ItemBudget {
    left: usize,
}

impl ItemBudget {
    /// How many items a document has at most that [`parse_query`](crate::parse_query) reads.
    pub const DEFAULT: usize = 250_000;

    /// Allows so many items, for all documents together that it is used for.
    #[must_use]
    pub const fn new(items: usize) -> Self {
        Self { left: items }
    }

    /// For text that no client has a say in.
    pub(super) const fn unlimited() -> Self {
        Self::new(usize::MAX)
    }

    /// How many items there may be from now on.
    #[must_use]
    pub const fn left(&self) -> usize {
        self.left
    }

    /// Counts one more, and says whether there may be one.
    #[inline]
    pub(super) fn take(&mut self) -> bool {
        match self.left.checked_sub(1) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

impl Default for ItemBudget {
    fn default() -> Self {
        Self::new(Self::DEFAULT)
    }
}
