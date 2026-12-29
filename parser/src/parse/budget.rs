// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "incremental-delivery")]
use crate::types::plan::LaterDirective;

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
/// parse_query_within("{ user(id: 1) }", &mut budget, 128).unwrap();
/// assert_eq!(budget.left(), 2);
/// let error = parse_query_within("{ user(id: 1) }", &mut budget, 128).unwrap_err();
/// assert!(matches!(error, Error::TooManyItems { .. }));
/// ```
#[doc(hidden)] // For `graphql-turbo`, which counts the documents of a batch together.
#[derive(Debug)]
pub struct ItemBudget {
    left: usize,
    #[cfg(feature = "incremental-delivery")]
    has_later: bool,
}

impl ItemBudget {
    /// How many items a document has at most that [`parse_query`](crate::parse_query) reads.
    pub const DEFAULT: usize = 50_000;

    /// Allows so many items, for all documents together that it is used for.
    #[must_use]
    pub const fn new(items: usize) -> Self {
        Self {
            left: items,
            #[cfg(feature = "incremental-delivery")]
            has_later: false,
        }
    }

    /// Whether one of the documents has a `@defer` or a `@stream`.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub const fn has_later(&self) -> bool {
        self.has_later
    }

    /// Notes the name of a directive.
    #[cfg(feature = "incremental-delivery")]
    #[inline]
    pub(super) fn note_directive(&mut self, name: &str) {
        self.has_later |= LaterDirective::named(name).is_some();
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

    /// Counts one more, if there may be one.
    #[inline]
    pub(super) fn take(&mut self) -> Option<Counted> {
        self.left = self.left.checked_sub(1)?;
        Some(Counted(()))
    }
}

/// Says that an item was counted. What an item takes memory in asks for one, and only
/// [`ItemBudget::take`] makes it, so none is kept that was not counted.
#[derive(Debug)]
#[must_use]
pub(super) struct Counted(());

/// The lists of a type that were counted and are not made yet.
#[derive(Default)]
pub(super) struct CountedLists(usize);

impl CountedLists {
    pub(super) const fn len(&self) -> usize {
        self.0
    }

    #[inline]
    pub(super) fn add(&mut self, Counted(()): Counted) {
        self.0 += 1;
    }

    /// The one that is to be made next.
    #[inline]
    pub(super) fn next(&mut self) -> Option<Counted> {
        self.0 = self.0.checked_sub(1)?;
        Some(Counted(()))
    }
}

/// Lists of one kind that are not read to their end yet, see [`Lists`](super::Lists).
pub(super) struct Unfinished<T>(Vec<T>);

impl<T> Default for Unfinished<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

/// More of them are not copied to where they stay.
const LONG_LIST: usize = 1024;

impl<T> Unfinished<T> {
    #[inline]
    pub(super) const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the next one needs more memory, see [`Unfinished::grow`].
    #[inline]
    pub(super) const fn is_full(&self) -> bool {
        self.0.len() == self.0.capacity()
    }

    #[inline]
    pub(super) fn push(&mut self, item: T, Counted(()): Counted) {
        self.0.push(item);
    }

    /// Makes room for as many as the rest of the text has if it goes on like this, and
    /// for no more than there are. Twice as many each time would leave half of the memory
    /// of a long list empty. `read` is how much of the text was read, and `left` the rest.
    pub(super) fn grow(&mut self, (read, left): (usize, usize)) {
        let len = self.0.len();
        if len < LONG_LIST {
            self.0.reserve(1);
            return;
        }
        let rest = len.saturating_mul(left) / read.max(1);
        let rest = rest + rest / 32 + 16;
        self.0.reserve_exact(rest.clamp(len / 8, len));
    }

    /// Takes those from `start` on, one after the other.
    #[inline]
    pub(super) fn drain(&mut self, start: usize) -> std::vec::Drain<'_, T> {
        self.0.drain(start..)
    }

    /// Takes what a list has from `start` on.
    #[inline]
    pub(super) fn taken<C: FromIterator<T>>(&mut self, start: usize) -> C {
        if start == 0 && self.0.len() > LONG_LIST {
            // A `Vec` is made of the same memory again.
            self.0.shrink_to_fit();
            return std::mem::take(&mut self.0).into_iter().collect();
        }
        self.0.drain(start..).collect()
    }
}

/// A list of one item.
#[inline]
pub(super) fn only<T, C: FromIterator<T>>(item: T, Counted(()): Counted) -> C {
    std::iter::once(item).collect()
}

impl Default for ItemBudget {
    fn default() -> Self {
        Self::new(Self::DEFAULT)
    }
}
