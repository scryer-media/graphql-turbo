// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How long the answers are that a hub keeps, and which of them goes first.
//!
//! All groups of a topic share its room, and none has a fixed part of it. If the answers are too
//! long together, the group that has the most lets go of its oldest one, again and again until
//! they are not. So with `n` groups, one that has no more than an `n`th of the room keeps all of
//! its answers, whatever the others do, and what some do not use is for the others. Nothing has
//! to be divided anew when a group comes or goes.
//!
//! It is the same among all who have answers of a hub: its topics, and its subscribers with what
//! they remember. They have a [`Budget`] together. If there is too much, the [`Holder`] that has
//! the most lets go of its oldest answer, whoever it was that added one. Nobody is refused room
//! for what others have.
//!
//! To add or remove an answer is logarithmic in the number of the groups that have any, and in
//! that of the answers of the group. The hub does not have to be locked for it as long as there
//! is room, see [`Budget`].

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

/// Has answers that count for a [`Budget`].
pub(super) trait Holder: Send + Sync {
    /// Lets go of the oldest answer, if there are still so many bytes and there is still too much
    /// in all. Nothing of a hub is locked when this is called.
    fn let_go(&self, bytes: usize);
}

/// How long the answers of a hub are together, and who has the most.
///
/// To know that exactly, each answer would have to lock this. Instead, a holder is in the order
/// with a number that it has not more than. It takes a new one only when it has outgrown that,
/// which is the next power of two, so it comes here as often as its bytes have doubled. Who looks
/// for the one with the most starts with the highest number, and corrects each that is too high:
/// the first one that is right is the one with the most. A number is corrected once for each time
/// that it was made too high, so the whole of it costs the logarithm of the number of holders for
/// each answer, and there is no walk over all of them.
///
/// It is locked last: nothing else is while it is.
pub(crate) struct Budget {
    bytes: AtomicUsize,
    max: usize,
    /// How many answers there was no room for.
    refused: AtomicU64,
    order: Mutex<Order>,
}

#[derive(Default)]
struct Order {
    /// By [`Has::noted`] and [`Has::id`]. Who has nothing need not be there.
    holders: BTreeMap<(usize, u64), InOrder>,
    last_id: u64,
}

struct InOrder {
    has: Arc<Has>,
    holder: Weak<dyn Holder>,
}

/// How much a holder has.
struct Has {
    id: u64,
    bytes: AtomicUsize,
    /// Not less than `bytes`, but for a moment after some were added. It changes only while the
    /// order is locked. 0 if the holder is not in that.
    noted: AtomicUsize,
}

/// The one with the most.
enum Largest {
    Holder(Arc<dyn Holder>, usize),
    /// It is about to give back this much.
    Leaving(usize),
    /// So many numbers were corrected that others should have their turn.
    NotYet,
    Nobody,
}

/// What is noted at least, so that few answers need no order.
const LEAST: usize = 1_024;

/// How many numbers are corrected while the order is locked.
const CORRECTED: usize = 64;

impl Budget {
    pub(super) fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            bytes: AtomicUsize::new(0),
            max,
            refused: AtomicU64::new(0),
            order: Mutex::default(),
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes.load(Ordering::SeqCst)
    }

    pub(super) fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    pub(super) fn refuse(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn is_over(&self) -> bool {
        self.bytes() > self.max
    }

    fn order(&self) -> MutexGuard<'_, Order> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has the largest ones let go of answers until there is no more than there may be. It is
    /// for the one who added something, once nothing is locked any more.
    pub(super) fn make_room(&self) {
        // Who is dropped just now gives back what it had, and nobody else has to. If that is less
        // than it seems, there is still too much after this. Then the last thing that it does is
        // to make room itself.
        let mut leaving = 0_usize;
        while self.bytes().saturating_sub(leaving) > self.max {
            match self.largest() {
                Largest::Holder(holder, bytes) => holder.let_go(bytes),
                Largest::Leaving(bytes) => leaving = leaving.saturating_add(bytes),
                Largest::NotYet => {}
                Largest::Nobody => return,
            }
        }
    }

    fn largest(&self) -> Largest {
        let mut order = self.order();
        for _ in 0..CORRECTED {
            let Some(last) = order.holders.last_entry() else {
                return Largest::Nobody;
            };
            let (noted, id) = *last.key();
            let bytes = last.get().has.bytes.load(Ordering::SeqCst);
            if bytes >= noted {
                // It may have more meanwhile, and is the one that adds it.
                if let Some(holder) = last.get().holder.upgrade() {
                    return Largest::Holder(holder, noted);
                }
                last.remove().has.noted.store(0, Ordering::SeqCst);
                return Largest::Leaving(bytes);
            }
            let in_order = last.remove();
            let has = &in_order.has;
            // Who adds something at the same time sees this number, or is seen here.
            has.noted.store(bytes, Ordering::SeqCst);
            let noted = bytes.max(has.bytes.load(Ordering::SeqCst));
            has.noted.store(noted, Ordering::SeqCst);
            if noted > 0 {
                order.holders.insert((noted, id), in_order);
            }
        }
        Largest::NotYet
    }
}

/// What one holder has of a [`Budget`].
///
/// First the holder has an answer and then the hub, and the other way around when it goes. So
/// whatever is too much in all is found with a holder.
pub(crate) struct Share {
    budget: Arc<Budget>,
    has: Arc<Has>,
    holder: Weak<dyn Holder>,
}

impl Share {
    pub(super) fn new(budget: &Arc<Budget>, holder: Weak<dyn Holder>) -> Self {
        let id = {
            let mut order = budget.order();
            order.last_id += 1;
            order.last_id
        };
        let has = Arc::new(Has {
            id,
            bytes: AtomicUsize::new(0),
            noted: AtomicUsize::new(0),
        });
        Self {
            budget: budget.clone(),
            has,
            holder,
        }
    }

    pub(super) const fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }

    pub(super) fn bytes(&self) -> usize {
        self.has.bytes.load(Ordering::SeqCst)
    }

    /// The most that one answer can have, if a holder may have `max`.
    pub(super) fn longest(&self, max: usize) -> usize {
        max.min(self.budget.max)
    }

    /// The holder has so much more.
    pub(super) fn hold(&self, bytes: usize) {
        let own = self.has.bytes.fetch_add(bytes, Ordering::SeqCst) + bytes;
        if own > self.has.noted.load(Ordering::SeqCst) {
            self.note(own);
        }
    }

    /// The hub has so much more, of what the holder has already.
    pub(super) fn count(&self, bytes: usize) {
        self.budget.bytes.fetch_add(bytes, Ordering::SeqCst);
    }

    /// The hub has so much less, of what the holder is to give back.
    pub(super) fn uncount(&self, bytes: usize) {
        self.budget.bytes.fetch_sub(bytes, Ordering::SeqCst);
    }

    /// The holder has so much less.
    pub(super) fn give_back(&self, bytes: usize) {
        self.has.bytes.fetch_sub(bytes, Ordering::SeqCst);
    }

    #[cold]
    fn note(&self, bytes: usize) {
        let mut order = self.budget.order();
        let noted = self.has.noted.load(Ordering::SeqCst);
        if bytes <= noted {
            return;
        }
        let in_order = order.holders.remove(&(noted, self.has.id));
        let in_order = in_order.unwrap_or_else(|| InOrder {
            has: self.has.clone(),
            holder: self.holder.clone(),
        });
        let noted = bytes.checked_next_power_of_two().unwrap_or(usize::MAX);
        let noted = noted.max(LEAST);
        self.has.noted.store(noted, Ordering::SeqCst);
        order.holders.insert((noted, self.has.id), in_order);
    }
}

impl Drop for Share {
    /// The hub has been given back what the holder had. Nothing is locked, see
    /// [`Budget::make_room`].
    fn drop(&mut self) {
        if self.has.noted.load(Ordering::SeqCst) > 0 {
            let mut order = self.budget.order();
            let noted = self.has.noted.swap(0, Ordering::SeqCst);
            order.holders.remove(&(noted, self.has.id));
        }
        // Someone may have relied on more than that was.
        self.budget.make_room();
    }
}

/// The answers of a topic, by their groups and events.
pub(super) struct Answers {
    max: usize,
    /// Of all topics.
    share: Share,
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
    pub(super) const fn new(max: usize, share: Share) -> Self {
        Self {
            max,
            share,
            groups: BTreeMap::new(),
            by_bytes: BTreeSet::new(),
        }
    }

    /// Counts an answer. `false` if it is too long to be kept at all, and is not counted: to let
    /// go of others would not help.
    pub(super) fn add(&mut self, answer: AnswerOf, bytes: usize) -> bool {
        self.remove(answer);
        if bytes > self.share.longest(self.max) {
            self.share.budget().refuse();
            return false;
        }
        let of_group = self.groups.entry(answer.group).or_default();
        self.by_bytes.remove(&(of_group.bytes, answer.group));
        of_group.events.insert(answer.event, bytes);
        of_group.bytes += bytes;
        self.by_bytes.insert((of_group.bytes, answer.group));
        self.share.hold(bytes);
        self.share.count(bytes);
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
        self.share.uncount(bytes);
        self.share.give_back(bytes);
        if of_group.events.is_empty() {
            self.groups.remove(&answer.group);
        } else {
            self.by_bytes.insert((of_group.bytes, answer.group));
        }
    }

    /// The next answer that has to go as the topic has too much, which is not counted any more.
    /// `None` once there is room for the others.
    pub(super) fn too_long(&mut self) -> Option<AnswerOf> {
        if self.share.bytes() <= self.max {
            return None;
        }
        self.oldest()
    }

    /// The next one to go for others, see [`Holder::let_go`].
    pub(super) fn for_others(&mut self, bytes: usize) -> Option<AnswerOf> {
        if self.share.bytes() < bytes || !self.share.budget().is_over() {
            return None;
        }
        self.oldest()
    }

    /// The oldest answer of the group with the most, which is not counted any more.
    fn oldest(&mut self) -> Option<AnswerOf> {
        let (_, group) = *self.by_bytes.last()?;
        let (event, _) = self.groups.get(&group)?.events.first_key_value()?;
        let answer = AnswerOf {
            group,
            event: *event,
        };
        self.remove(answer);
        self.share.budget().refuse();
        Some(answer)
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        self.share.uncount(self.share.bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn answer(group: u64, event: u64) -> AnswerOf {
        AnswerOf { group, event }
    }

    /// One that has no room for others to take.
    struct Nobody;

    impl Holder for Nobody {
        fn let_go(&self, _: usize) {}
    }

    fn alone(max: usize, budget: &Arc<Budget>) -> Answers {
        Answers::new(max, Share::new(budget, Weak::<Nobody>::new()))
    }

    /// The groups and events of those that go.
    fn gone(answers: &mut Answers) -> Vec<(u64, u64)> {
        let gone = std::iter::from_fn(|| answers.too_long());
        let gone = gone.map(|it| (it.group, it.event)).collect();
        assert!(answers.share.bytes() <= answers.max);
        assert_eq!(answers.groups.len(), answers.by_bytes.len());
        let bytes: usize = answers.groups.values().map(|it| it.bytes).sum();
        assert_eq!(answers.share.bytes(), bytes);
        gone
    }

    #[test]
    fn who_has_the_most_loses_the_oldest() {
        let mut answers = alone(100, &Budget::new(1_000));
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
        let budget = Budget::new(1_000);
        let mut answers = alone(100, &budget);
        assert!(answers.add(answer(1, 1), 100));
        assert!(!answers.add(answer(1, 2), 101));
        assert_eq!(gone(&mut answers), []);
        assert_eq!(answers.share.bytes(), 100);
        // Each counts once.
        assert!(answers.add(answer(1, 1), 60));
        assert_eq!(answers.share.bytes(), 60);
        answers.remove(answer(1, 1));
        assert_eq!((answers.share.bytes(), answers.groups.len()), (0, 0));
        assert_eq!((budget.bytes(), budget.refused()), (0, 1));
        // Nor is one that all of the hub has no room for.
        assert!(!alone(5_000, &budget).add(answer(1, 1), 1_001));
    }

    /// A topic, as the budget sees it.
    struct Topic(Mutex<Answers>);

    impl Topic {
        fn new(max: usize, budget: &Arc<Budget>) -> Arc<Self> {
            Arc::new_cyclic(|own: &Weak<Self>| {
                let share = Share::new(budget, own.clone());
                Self(Mutex::new(Answers::new(max, share)))
            })
        }

        fn add(&self, event: u64, bytes: usize) -> bool {
            let mut answers = self.0.lock().unwrap();
            let is_added = answers.add(answer(1, event), bytes);
            let budget = answers.share.budget().clone();
            drop(answers);
            budget.make_room();
            assert!(!budget.is_over());
            is_added
        }

        fn bytes(&self) -> usize {
            self.0.lock().unwrap().share.bytes()
        }
    }

    impl Holder for Topic {
        fn let_go(&self, bytes: usize) {
            self.0.lock().unwrap().for_others(bytes);
        }
    }

    /// Whoever adds something, it is the one with the most that loses its oldest.
    #[test]
    fn the_topic_with_the_most_lets_go() {
        let budget = Budget::new(1_000);
        let topics = [(); 5].map(|()| Topic::new(5_000, &budget));
        let bytes = || topics.each_ref().map(|it| it.bytes());
        for event in 1..=200 {
            assert!(topics[0].add(event, 10));
        }
        // One alone has all of it.
        assert_eq!(bytes(), [1_000, 0, 0, 0, 0]);
        // One that has no more than its part loses nothing.
        for (at, event) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            assert!(topics[at].add(event, 100));
        }
        assert_eq!(bytes(), [600, 200, 200, 0, 0]);
        for event in 1..=100 {
            assert!(topics[3].add(event, 10));
            assert!(topics[4].add(event, 10));
        }
        let [first, second, third, fourth, fifth] = bytes();
        assert_eq!((second, third), (200, 200));
        assert!(
            [first, fourth, fifth]
                .iter()
                .all(|it| (190..=210).contains(it))
        );
        // With an answer as long as all of the room, the topic has the most until that is gone.
        assert!(topics[1].add(3, 1_000));
        assert_eq!(bytes(), [first, 0, third, fourth, fifth]);
        assert!(!topics[2].add(3, 1_001));
        drop(topics);
        assert_eq!(budget.bytes(), 0);
        assert!(budget.order().holders.is_empty());
    }

    /// What a holder gives back can be less than it has, as others remember the same.
    #[test]
    fn who_leaves_makes_the_room_that_others_relied_on() {
        let budget = Budget::new(1_000);
        let topic = Topic::new(5_000, &budget);
        assert!(topic.add(1, 600));
        let leaving = Share::new(&budget, Weak::<Nobody>::new());
        leaving.hold(5_000);
        leaving.count(10);
        assert!(topic.0.lock().unwrap().add(answer(1, 2), 500));
        budget.make_room();
        assert_eq!((budget.bytes(), topic.bytes()), (1_110, 1_100));
        leaving.uncount(10);
        drop(leaving);
        assert_eq!((budget.bytes(), topic.bytes()), (500, 500));
    }

    /// There is no walk over those that have little.
    #[test]
    fn the_largest_is_found_without_the_others() {
        let budget = Budget::new(1_000_000);
        let topics = Vec::from_iter((0..500).map(|_| Topic::new(1_000_000, &budget)));
        for topic in &topics {
            assert!(topic.add(1, 100));
        }
        let noted = || {
            let order = budget.order();
            let noted = order.holders.keys().map(|(noted, _)| *noted);
            noted.collect::<Vec<_>>()
        };
        assert_eq!(noted(), [LEAST; 500]);
        for event in 2..=2_000 {
            assert!(topics[7].add(event, 1_000));
        }
        assert_eq!(topics[7].bytes(), 950_000);
        // None of them was looked at, though there was too much more than a thousand times.
        assert_eq!(noted()[..499], [LEAST; 499]);
        assert_eq!(budget.refused(), 1_050);
    }

    /// Whoever does what at the same time, in the end each byte is counted once.
    #[test]
    fn many_threads_make_room() {
        let budget = Budget::new(10_000);
        let topics = [(); 4].map(|()| Topic::new(5_000, &budget));
        std::thread::scope(|scope| {
            for (at, topic) in topics.iter().enumerate() {
                let budget = &budget;
                scope.spawn(move || {
                    for event in 0..500 {
                        let mut answers = topic.0.lock().unwrap();
                        assert!(answers.add(answer(1, event), 100 * (at + 1)));
                        while answers.too_long().is_some() {}
                        drop(answers);
                        budget.make_room();
                    }
                });
            }
        });
        assert!(!budget.is_over());
        let bytes: usize = topics.iter().map(|topic| topic.bytes()).sum();
        assert_eq!(budget.bytes(), bytes);
        assert!(topics.iter().all(|topic| topic.bytes() >= 1_000));
        for topic in &topics {
            let has = topic.0.lock().unwrap().share.has.clone();
            let noted = has.noted.load(Ordering::SeqCst);
            assert!(noted >= has.bytes.load(Ordering::SeqCst));
            assert!(budget.order().holders.contains_key(&(noted, has.id)));
        }
        drop(topics);
        assert_eq!(budget.bytes(), 0);
    }
}
