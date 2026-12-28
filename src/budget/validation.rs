// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The steps that the validation of a document takes.

/// Says that what is done for the validation of a document was counted.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Stepped(());

impl Stepped {
    /// For what is done once at most for each thing in a document.
    pub(crate) const ONCE: Self = Self(());
}

/// How many steps of one kind the validation of a document may still take. One task
/// validates a document, so these are plain numbers.
#[derive(Clone, Debug, Default)]
pub(crate) struct Steps {
    left: usize,
    /// Whether there were too few left, and so there are none any more.
    is_exhausted: bool,
}

impl Steps {
    pub(crate) const fn new(most: usize) -> Self {
        Self {
            left: most,
            is_exhausted: false,
        }
    }

    /// Uses up some of them, if there are as many.
    #[inline]
    pub(crate) fn take(&mut self, steps: usize) -> Option<Stepped> {
        match self.left.checked_sub(steps) {
            Some(left) => self.left = left,
            None => self.is_exhausted = true,
        }
        (!self.is_exhausted).then_some(Stepped(()))
    }

    pub(crate) const fn left(&self) -> usize {
        self.left
    }

    pub(crate) const fn is_exhausted(&self) -> bool {
        self.is_exhausted
    }
}

/// How much was gone through for the operations of a document, which can all lead to the
/// same fragments. A document with one operation needs one step for each thing in it.
#[derive(Debug, Default)]
pub(crate) struct Walked(usize);

impl Walked {
    const MIN: usize = 1_000_000;
    const PER_ENTRY: usize = 8;

    /// Lets another operation be gone through, unless it was too much already for a
    /// document that has so many `entries`.
    #[inline]
    pub(crate) fn go_on(&self, entries: usize) -> Option<Stepped> {
        let most = Self::MIN.saturating_add(Self::PER_ENTRY.saturating_mul(entries));
        (self.0 <= most).then_some(Stepped(()))
    }

    #[inline]
    pub(crate) fn add(&mut self, steps: usize) {
        self.0 += steps;
    }

    pub(crate) const fn steps(&self) -> usize {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step that there is no room for does not leave the rest to smaller ones.
    #[test]
    fn steps_end_for_good() {
        let mut steps = Steps::new(10);
        assert!(steps.take(4).is_some());
        assert_eq!(steps.left(), 6);
        assert!(steps.take(6).is_some());
        assert!(steps.take(0).is_some());
        assert!(!steps.is_exhausted());

        let mut steps = Steps::new(10);
        assert!(steps.take(11).is_none());
        assert!(steps.is_exhausted());
        assert!(steps.take(1).is_none());
    }

    #[test]
    fn a_document_is_gone_through_as_often_as_its_size_allows() {
        let mut walked = Walked::default();
        walked.add(1_000_080);
        assert!(walked.go_on(10).is_some());
        walked.add(1);
        assert!(walked.go_on(10).is_none());
        assert!(walked.go_on(11).is_some());
        assert!(walked.go_on(usize::MAX).is_some());
    }
}
