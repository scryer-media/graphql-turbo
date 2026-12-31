// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How long the answers are that a topic keeps with its events, and which of them goes first.
//!
//! All groups of a topic share the room, and none has a fixed part of it. If the answers are too
//! long together, the group that has the most lets go of its oldest one, again and again until
//! they are not. So with `n` groups, one that has no more than an `n`th of the room keeps all of
//! its answers, whatever the others do, and what some do not use is for the others. Nothing has
//! to be divided anew when a group comes or goes.
//!
//! All topics of a hub have a [`Budget`] together, which is also for the answers that their
//! subscribers remember. Nobody waits for another topic or looks into it to make room. Instead,
//! no one has more than what is left over: whoever would, lets go of its own. So one topic that
//! takes all it can has half of the budget, two of them have a third each, and so on. There is
//! always some room for another one, and never more in all than the budget.
//!
//! To add or remove an answer is logarithmic in the number of the groups that have any, and in
//! that of the answers of the group.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

/// How long the answers of a hub are together.
pub(crate) struct Budget {
    bytes: AtomicUsize,
    max: usize,
    /// How many answers there was no room for.
    refused: AtomicU64,
}

impl Budget {
    pub(super) fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            bytes: AtomicUsize::new(0),
            max,
            refused: AtomicU64::new(0),
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(super) fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    /// What is left. Who adds something does that first and then looks at this, so that of two
    /// at once the second one sees both.
    fn room(&self) -> usize {
        self.max.saturating_sub(self.bytes())
    }

    fn add(&self, bytes: usize) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    fn subtract(&self, bytes: usize) {
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
    }

    fn refuse(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }
}

/// What one subscriber has of a [`Budget`].
pub(crate) struct Share {
    budget: Arc<Budget>,
    bytes: AtomicUsize,
    max: usize,
}

/// A part of a [`Share`], for as long as this is there.
pub(crate) struct Remembered {
    share: Arc<Share>,
    bytes: usize,
}

impl Share {
    pub(super) fn new(budget: &Arc<Budget>, max: usize) -> Arc<Self> {
        Arc::new(Self {
            budget: budget.clone(),
            bytes: AtomicUsize::new(0),
            max,
        })
    }

    /// `None` if there is no room for as many.
    pub(crate) fn remember(self: &Arc<Self>, bytes: usize) -> Option<Remembered> {
        let budget = &self.budget;
        // More than there can be would come to a wrong sum.
        if bytes > self.max.min(budget.max) {
            budget.refuse();
            return None;
        }
        let own = self.bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        budget.add(bytes);
        // Gives it back if there is none.
        let remembered = Remembered {
            share: self.clone(),
            bytes,
        };
        if own > self.max.min(budget.room()) {
            budget.refuse();
            return None;
        }
        Some(remembered)
    }
}

impl Drop for Remembered {
    fn drop(&mut self) {
        self.share.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
        self.share.budget.subtract(self.bytes);
    }
}

/// The answers of a topic, by their groups and events.
pub(super) struct Answers {
    bytes: usize,
    max: usize,
    /// Of all topics.
    budget: Arc<Budget>,
    /// By the numbers of the groups. There is nothing for a group without any.
    groups: BTreeMap<u64, OfGroup>,
    /// The same groups, by how long their answers are.
    by_bytes: BTreeSet<(usize, u64)>,
}

#[derive(Default)]
struct OfGroup {
    bytes: usize,
    /// How long each is, by the numbers of the events.
    events: BTreeMap<u64, usize>,
}

/// Which answer is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AnswerOf {
    pub(super) group: u64,
    pub(super) event: u64,
}

impl Answers {
    pub(super) const fn new(max: usize, budget: Arc<Budget>) -> Self {
        Self {
            bytes: 0,
            max,
            budget,
            groups: BTreeMap::new(),
            by_bytes: BTreeSet::new(),
        }
    }

    /// Counts an answer. `false` if it is too long to be kept at all, and is not counted: to let
    /// go of others would not help.
    pub(super) fn add(&mut self, answer: AnswerOf, bytes: usize) -> bool {
        self.remove(answer);
        // Alone it could have half of what the others leave.
        let room = self.budget.room().saturating_add(self.bytes) / 2;
        if bytes > self.max.min(room) {
            self.budget.refuse();
            return false;
        }
        let of_group = self.groups.entry(answer.group).or_default();
        self.by_bytes.remove(&(of_group.bytes, answer.group));
        of_group.events.insert(answer.event, bytes);
        of_group.bytes += bytes;
        self.by_bytes.insert((of_group.bytes, answer.group));
        self.bytes += bytes;
        self.budget.add(bytes);
        true
    }

    /// The answer is gone. Nothing happens if it was not there.
    pub(super) fn remove(&mut self, answer: AnswerOf) {
        let Some(of_group) = self.groups.get_mut(&answer.group) else {
            return;
        };
        let Some(bytes) = of_group.events.remove(&answer.event) else {
            return;
        };
        self.by_bytes.remove(&(of_group.bytes, answer.group));
        of_group.bytes -= bytes;
        self.bytes -= bytes;
        self.budget.subtract(bytes);
        if of_group.events.is_empty() {
            self.groups.remove(&answer.group);
        } else {
            self.by_bytes.insert((of_group.bytes, answer.group));
        }
    }

    /// The next answer that has to go, which is not counted any more. `None` once there is room
    /// for the others.
    pub(super) fn too_long(&mut self) -> Option<AnswerOf> {
        if self.bytes <= self.max.min(self.budget.room()) {
            return None;
        }
        let (_, group) = *self.by_bytes.last()?;
        let (event, _) = self.groups.get(&group)?.events.first_key_value()?;
        let answer = AnswerOf {
            group,
            event: *event,
        };
        self.remove(answer);
        self.budget.refuse();
        Some(answer)
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        self.budget.subtract(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn answer(group: u64, event: u64) -> AnswerOf {
        AnswerOf { group, event }
    }

    /// The groups and events of those that go.
    fn gone(answers: &mut Answers) -> Vec<(u64, u64)> {
        let gone = std::iter::from_fn(|| answers.too_long());
        let gone = gone.map(|it| (it.group, it.event)).collect();
        assert!(answers.bytes <= answers.max);
        assert!(answers.budget.bytes() <= answers.budget.max);
        assert_eq!(answers.groups.len(), answers.by_bytes.len());
        let bytes: usize = answers.groups.values().map(|it| it.bytes).sum();
        assert_eq!(answers.bytes, bytes);
        gone
    }

    #[test]
    fn who_has_the_most_loses_the_oldest() {
        let mut answers = Answers::new(100, Budget::new(1_000));
        for event in 1..=6 {
            assert!(answers.add(answer(1, event), 10));
        }
        assert!(answers.add(answer(2, 1), 40));
        assert_eq!(gone(&mut answers), []);
        assert!(answers.add(answer(2, 2), 10));
        assert_eq!(gone(&mut answers), [(1, 1)]);
        // Now they have as much as each other. One with a third of the room at most keeps it.
        assert!(answers.add(answer(3, 1), 33));
        assert_eq!(gone(&mut answers), [(2, 1)]);
        assert!(answers.add(answer(1, 7), 50));
        assert_eq!(gone(&mut answers), [(1, 2), (1, 3), (1, 4), (1, 5), (1, 6)]);
        // A group that is gone leaves its room to the others.
        answers.remove(answer(3, 1));
        answers.remove(answer(3, 1));
        assert!(answers.add(answer(2, 3), 30));
        assert_eq!(gone(&mut answers), []);
    }

    #[test]
    fn one_that_is_too_long_takes_nothing() {
        let mut answers = Answers::new(100, Budget::new(1_000));
        assert!(answers.add(answer(1, 1), 100));
        assert!(!answers.add(answer(1, 2), 101));
        assert_eq!(gone(&mut answers), []);
        assert_eq!(answers.bytes, 100);
        // Each counts once.
        assert!(answers.add(answer(1, 1), 60));
        assert_eq!(answers.bytes, 60);
        answers.remove(answer(1, 1));
        assert_eq!((answers.bytes, answers.groups.len()), (0, 0));
        assert_eq!((answers.budget.bytes(), answers.budget.refused()), (0, 1));
    }

    /// However many topics take what they can, there is some room for another one.
    #[test]
    fn no_topic_has_more_than_what_is_left_over() {
        let budget = Budget::new(1_000);
        let mut topics = [(); 5].map(|()| Answers::new(600, budget.clone()));
        for event in 1..=100 {
            assert!(topics[0].add(answer(1, event), 10));
            gone(&mut topics[0]);
        }
        assert_eq!(budget.bytes(), 500);
        for (at, bytes) in [(1, 250), (2, 120), (3, 60), (4, 30)] {
            for event in 1..=100 {
                topics[at].add(answer(1, event), 10);
                gone(&mut topics[at]);
            }
            assert_eq!(topics[at].bytes, bytes);
        }
        // The first one has less once it goes on, and nobody takes that from it.
        topics[0].add(answer(1, 101), 10);
        assert!(!gone(&mut topics[0]).is_empty());
        assert_eq!(topics[0].bytes, 270);
        // What a subscriber remembers is of the same budget.
        let share = Share::new(&budget, 600);
        assert!(share.remember(140).is_none());
        let some = share.remember(130).unwrap();
        assert!(share.remember(10).is_none());
        assert_eq!(budget.bytes(), 730 + 130);
        drop((some, topics));
        assert_eq!(budget.bytes(), 0);
        // It has a bound of its own.
        let some = share.remember(500).unwrap();
        assert_eq!(budget.bytes(), 500);
        assert!(share.remember(usize::MAX).is_none());
        drop(some);
        assert!(Share::new(&budget, 100).remember(101).is_none());
        assert_eq!(
            (budget.bytes(), share.bytes.load(Ordering::Relaxed)),
            (0, 0)
        );
    }
}
