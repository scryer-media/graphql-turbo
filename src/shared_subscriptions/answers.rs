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
//! To add or remove an answer is logarithmic in the number of the groups that have any, and in
//! that of the answers of the group.

use std::collections::{BTreeMap, BTreeSet};

/// The answers of a topic, by their groups and events.
pub(super) struct Answers {
    bytes: usize,
    max: usize,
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
    pub(super) const fn new(max: usize) -> Self {
        Self {
            bytes: 0,
            max,
            groups: BTreeMap::new(),
            by_bytes: BTreeSet::new(),
        }
    }

    /// Counts an answer. `false` if it is too long to be kept at all, and is not counted: to let
    /// go of others would not help.
    pub(super) fn add(&mut self, answer: AnswerOf, bytes: usize) -> bool {
        self.remove(answer);
        if bytes > self.max {
            return false;
        }
        let of_group = self.groups.entry(answer.group).or_default();
        self.by_bytes.remove(&(of_group.bytes, answer.group));
        of_group.events.insert(answer.event, bytes);
        of_group.bytes += bytes;
        self.by_bytes.insert((of_group.bytes, answer.group));
        self.bytes += bytes;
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
        if of_group.events.is_empty() {
            self.groups.remove(&answer.group);
        } else {
            self.by_bytes.insert((of_group.bytes, answer.group));
        }
    }

    /// The next answer that has to go, which is not counted any more. `None` once there is room
    /// for the others.
    pub(super) fn too_long(&mut self) -> Option<AnswerOf> {
        if self.bytes <= self.max {
            return None;
        }
        let (_, group) = *self.by_bytes.last()?;
        let (event, _) = self.groups.get(&group)?.events.first_key_value()?;
        let answer = AnswerOf {
            group,
            event: *event,
        };
        self.remove(answer);
        Some(answer)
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
        assert_eq!(answers.groups.len(), answers.by_bytes.len());
        let bytes: usize = answers.groups.values().map(|it| it.bytes).sum();
        assert_eq!(answers.bytes, bytes);
        gone
    }

    #[test]
    fn who_has_the_most_loses_the_oldest() {
        let mut answers = Answers::new(100);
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
        let mut answers = Answers::new(100);
        assert!(answers.add(answer(1, 1), 100));
        assert!(!answers.add(answer(1, 2), 101));
        assert_eq!(gone(&mut answers), []);
        assert_eq!(answers.bytes, 100);
        // Each counts once.
        assert!(answers.add(answer(1, 1), 60));
        assert_eq!(answers.bytes, 60);
        answers.remove(answer(1, 1));
        assert_eq!((answers.bytes, answers.groups.len()), (0, 0));
    }
}
