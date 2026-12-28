// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The memory that a request takes before it has a use for it.

use std::sync::atomic::Ordering;

use super::Spent;

/// The most memory that a request takes for no other reason than that others like it took
/// as much, beyond what it has in its response so far. There is no more than a little
/// for each object of a query, but a short query can have thousands of them.
const AHEAD: usize = 1024 * 1024;

impl Spent {
    /// Memory of this size that the request has no use for yet, or of the `least` size if
    /// it took too much of it already.
    #[inline]
    pub(crate) fn take_ahead(&self, size: usize, least: usize) -> Ahead {
        if size <= least || self.takes_ahead(size) {
            Ahead(size)
        } else {
            Ahead(least)
        }
    }

    fn takes_ahead(&self, size: usize) -> bool {
        let ahead = self.ahead.load(Ordering::Relaxed);
        let most = AHEAD.saturating_add(self.bytes.load(Ordering::Relaxed));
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
/// [`Spent::take_ahead`].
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
        let spent = Spent::default();
        let half = 512 * 1024;
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), 512);
        assert_eq!(spent.take_ahead(100, 512).size(), 100);
        spent.add_bytes(half);
        assert_eq!(spent.take_ahead(half, 512).size(), half);
        assert_eq!(spent.take_ahead(half, 512).size(), 512);
    }
}
