// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What waits: how many fields and items at once.

use std::sync::atomic::Ordering;

use super::Requested;
use crate::validation::Limits;

impl Requested {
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
    pub(crate) fn has_room(&self, limits: &Limits) -> bool {
        (self.pending.load(Ordering::Relaxed) as usize) < limits.waiting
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
    requested: &'a Requested,
    count: u32,
}

impl<'a> Waits<'a> {
    pub(crate) const fn new(requested: &'a Requested) -> Self {
        Self {
            requested,
            count: 0,
        }
    }

    /// Whether none of them waits.
    #[inline]
    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether another one may be begun.
    #[inline]
    pub(crate) fn has_room(&self, limits: &Limits) -> bool {
        self.count == 0 || self.requested.has_room(limits)
    }

    /// One more waits.
    #[inline]
    pub(crate) fn add(&mut self) {
        self.count += 1;
        self.requested.pending.fetch_add(1, Ordering::Relaxed);
    }

    /// One of them is done.
    #[inline]
    pub(crate) fn remove(&mut self) {
        self.count -= 1;
        self.requested.pending.fetch_sub(1, Ordering::Relaxed);
    }

    /// Whether another one may be begun next to `waiting` that wait, of which not all
    /// have to be counted here.
    #[inline]
    pub(crate) fn has_room_next_to(&self, waiting: u32, limits: &Limits) -> bool {
        waiting == 0 || self.requested.has_room(limits)
    }

    /// Counts all but one of `waiting`, whatever was counted before.
    #[inline]
    pub(crate) fn set_others(&mut self, waiting: u32) {
        self.count = self.requested.count_others(self.count, waiting);
    }

    /// Counts those that wait together with one that is counted already, or that has
    /// nothing to be counted for: all but one of `count`. They count until this is
    /// dropped.
    #[inline]
    pub(crate) fn add_others(&mut self, count: usize) {
        // More do not fit in memory.
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        if count.saturating_sub(1) > self.count {
            self.count = self.requested.count_others(self.count, count);
        }
    }
}

impl Drop for Waits<'_> {
    #[inline]
    fn drop(&mut self) {
        self.requested.remove_others(self.count);
    }
}
