// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The memory of a request that its objects have while they wait.

use std::sync::atomic::Ordering;

use super::Requested;
use crate::validation::Limits;

/// What is counted as one.
pub(super) const PART: usize = 256;

/// What an object takes to wait, see [`Requested::hold`]. It is to be given back.
#[derive(Debug, Default)]
#[must_use]
pub(crate) struct Held(u16);

impl Requested {
    /// Counts what an object takes to wait, which is there until it is done. That is
    /// before it has it.
    ///
    /// Many can wait inside of each other while only one of them counts as waiting. So
    /// once they have as much as they may, no further item of a list or field of an object
    /// is begun next to one that waits, and an object that goes on takes as little as it
    /// can. What they wrote so far counts for the response.
    #[inline]
    pub(crate) fn hold(&self, bytes: usize) -> Held {
        // One with so many fields that they do not fit counts for as many as do.
        let parts = u16::try_from(bytes.div_ceil(PART)).unwrap_or(u16::MAX);
        self.held.fetch_add(parts.into(), Ordering::Relaxed);
        Held(parts)
    }

    #[inline]
    pub(crate) fn let_go(&self, held: &mut Held) {
        let Held(parts) = std::mem::take(held);
        self.held.fetch_sub(parts.into(), Ordering::Relaxed);
    }

    /// How many parts are held now.
    #[inline]
    pub(crate) fn held(&self) -> u32 {
        self.held.load(Ordering::Relaxed)
    }

    /// Counts what the other operations of its connection hold, while it runs.
    #[inline]
    pub(super) fn hold_others(&self, parts: u32) {
        self.held.fetch_add(parts, Ordering::Relaxed);
    }

    #[inline]
    pub(super) fn let_go_others(&self, parts: u32) {
        self.held.fetch_sub(parts, Ordering::Relaxed);
    }

    /// Whether the objects that wait have as much as they may.
    #[inline]
    pub(crate) fn holds_enough(&self, limits: &Limits) -> bool {
        self.held() as usize >= limits.held / PART
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_counts_until_it_is_given_back() {
        let requested = Requested::default();
        let limits = Limits {
            held: 1024,
            ..Limits::default()
        };
        let mut all: Vec<_> = [1, 256, 257].map(|bytes| requested.hold(bytes)).into();
        assert!(requested.holds_enough(&limits));
        requested.let_go(&mut all[0]);
        assert!(!requested.holds_enough(&limits));
        let mut large = requested.hold(usize::MAX);
        assert!(requested.holds_enough(&limits));
        for held in all.iter_mut().chain([&mut large]) {
            requested.let_go(held);
        }
        assert_eq!(requested.held.load(Ordering::Relaxed), 0);
    }
}
