// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The memory that a request takes before it has a use for it.

use std::sync::atomic::Ordering;

use super::Counters;
use crate::validation::Limits;

impl Counters {
    /// Memory of this size that the request has no use for yet, or of the `least` size if
    /// it took too much of it already.
    #[inline]
    pub(crate) fn take_ahead(&self, size: usize, least: usize, limits: &Limits) -> Ahead {
        if size <= least || self.takes_ahead(size, limits) {
            Ahead(size)
        } else {
            Ahead(least)
        }
    }

    fn takes_ahead(&self, size: usize, limits: &Limits) -> bool {
        let ahead = self.ahead.load(Ordering::Relaxed);
        let most = limits
            .ahead
            .saturating_add(self.bytes.load(Ordering::Relaxed));
        let size = u32::try_from(size).ok();
        let Some(after) = size.and_then(|size| ahead.checked_add(size)) else {
            return false;
        };
        let takes = after as usize <= most;
        if takes {
            self.ahead.fetch_add(after - ahead, Ordering::Relaxed);
        }
        takes
    }
}

/// Room that a request has for a text or for futures before it has a use for it, see
/// [`Counters::take_ahead`].
#[derive(Copy, Clone, Debug)]
pub(crate) struct Ahead(usize);

impl Ahead {
    pub(crate) const NONE: Self = Self(0);

    #[cfg(test)]
    pub(crate) const fn of(size: usize) -> Self {
        Self(size)
    }

    #[inline]
    pub(crate) const fn size(self) -> usize {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was written so far may be taken once more.
    #[test]
    fn memory_ahead_ends_with_a_little_for_each() {
        let counters = Counters::default();
        let limits = Limits::default();
        let half = 512 * 1024;
        assert_eq!(counters.take_ahead(half, 512, &limits).size(), half);
        assert_eq!(counters.take_ahead(half, 512, &limits).size(), half);
        assert_eq!(counters.take_ahead(half, 512, &limits).size(), 512);
        assert_eq!(counters.take_ahead(100, 512, &limits).size(), 100);
        counters.add_bytes(half);
        assert_eq!(counters.take_ahead(half, 512, &limits).size(), half);
        assert_eq!(counters.take_ahead(half, 512, &limits).size(), 512);
    }
}
