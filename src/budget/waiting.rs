// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What waits: how many fields and items at once.

use std::sync::atomic::Ordering;

use super::Spent;

/// How many fields and items of a request wait at once, or of a batch of them. Items of
/// lists and fields of objects that come after them are not begun before some of these are
/// there. Each list and each object has one that waits even so, or it would not go on.
const PENDING_AT_ONCE: u32 = 16 * 1024;

impl Spent {
    /// Counts all but one of the `waiting` that wait together, of which `counted` are
    /// already. Returns how many are then, for [`Self::remove_others`].
    #[inline(never)]
    pub(crate) fn count_others(&self, counted: u32, waiting: u32) -> u32 {
        let others = waiting.saturating_sub(1);
        if others < counted {
            self.pending.fetch_sub(counted - others, Ordering::Relaxed);
        } else {
            self.pending.fetch_add(others - counted, Ordering::Relaxed);
        }
        others
    }

    /// Whether another field or item may be begun next to one that waits.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.pending.load(Ordering::Relaxed) < PENDING_AT_ONCE
    }

    #[inline]
    pub(crate) fn remove_others(&self, counted: u32) {
        if counted > 0 {
            self.pending.fetch_sub(counted, Ordering::Relaxed);
        }
    }
}

/// How many items of a list wait, or fields of an object. The request counts them too,
/// until they are done or this is dropped.
pub(crate) struct Waits<'a> {
    spent: &'a Spent,
    count: u32,
}

impl<'a> Waits<'a> {
    pub(crate) const fn new(spent: &'a Spent) -> Self {
        Self { spent, count: 0 }
    }

    /// Whether none of them waits.
    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether another one may be begun.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.count == 0 || self.spent.has_room()
    }

    /// One more waits.
    #[inline]
    pub(crate) fn add(&mut self) {
        self.count += 1;
        self.spent.pending.fetch_add(1, Ordering::Relaxed);
    }

    /// One of them is done.
    #[inline]
    pub(crate) fn remove(&mut self) {
        self.count -= 1;
        self.spent.pending.fetch_sub(1, Ordering::Relaxed);
    }

    /// Counts those that wait together with one that is counted already, or that has
    /// nothing to be counted for: all but one of `count`. They count until this is
    /// dropped.
    #[inline]
    pub(crate) fn add_others(&mut self, count: usize) {
        // More do not fit in memory.
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        if count.saturating_sub(1) > self.count {
            self.count = self.spent.count_others(self.count, count);
        }
    }
}

impl Drop for Waits<'_> {
    #[inline]
    fn drop(&mut self) {
        self.spent.remove_others(self.count);
    }
}
