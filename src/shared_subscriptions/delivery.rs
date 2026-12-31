// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which events a subscriber that is behind is still sent, and which answers it has already.
//!
//! A [`Delivery`] says it for a hub. The events themselves are in the topic, which has each of
//! them once. What a subscriber has of its own is how far it is, and for
//! [`Delivery::LatestByKey`] a [`Line`] of the keys that wait for it. After an event is
//! resolved, [`Distinct`] knows whether the subscriber has that answer already.

use std::{
    collections::{BTreeMap, VecDeque},
    fmt::{self, Debug, Formatter},
    hash::Hash,
    marker::PhantomData,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

use super::{
    answers::{Budget, Holder, Share},
    pace::{ConflationKey, KeyOf},
};
use crate::hash::{HashMap, HashSet};

/// Which events a subscriber gets that is slower than they are sent, see
/// [`SharedOptions::delivery`](super::SharedOptions::delivery).
///
/// One that keeps up gets all of them in any case, and what is in an answer is never changed.
/// What a subscriber gets is in the order in which the events were sent, but for the keys of
/// [`Delivery::latest_by_key`], which has the order of each key.
#[non_exhaustive]
pub enum Delivery<T> {
    /// All events, in their order. What becomes of a subscriber that is too far behind is
    /// said by [`Lag`](super::Lag). This is the default.
    Every,
    /// Only the newest event waits for a subscriber. It is not sent those before that it has
    /// not taken. For events that each say all there is to know, such as a state.
    ///
    /// The topic keeps one event, so the capacity of the hub and its [`Lag`](super::Lag) are
    /// nothing to it.
    Latest,
    /// Only the newest event of each key waits, see [`Delivery::latest_by_key`].
    LatestByKey(ByKey<T>),
}

impl<T: Send + Sync + 'static> Delivery<T> {
    /// Only the newest event of each key waits for a subscriber, such as the last price of each
    /// article.
    ///
    /// The events of one key come in the order in which they were sent. The keys wait in a line
    /// for each subscriber, which takes the first one for each answer:
    ///
    /// - When it takes one, all keys that had an event since it did so last, and are not in the
    ///   line yet, go to the end of it. Among them, the one whose newest event is the oldest is
    ///   the first, and not the one that had an event first.
    /// - A key in the line keeps its place when there is a newer event of it, and has that one
    ///   when it is taken. After that it goes to the end again with its next event.
    ///
    /// The topic keeps only the newest event of a key, and nothing for a subscriber until it
    /// takes one, so it does not know which key had an event first. A key is always one of the
    /// next `max_keys` that are taken, however many events the others have, unless its event is
    /// no longer kept.
    ///
    /// A topic keeps the events of up to `max_keys` keys that some subscriber has yet to take;
    /// 0 is 1. If there is one more, the event that was sent the longest ago is no longer kept.
    /// A subscriber that needed it is behind, unless there is a newer event of that key when it
    /// comes to it: then it gets that one and has missed nothing but what was replaced. What
    /// becomes of one that is behind says [`Lag`](super::Lag). The capacity of the hub is nothing
    /// to it. No memory is reserved.
    ///
    /// This is what `max_keys` is multiplied with. A topic has the key, the event and some 200
    /// bytes for each of them, some 150 bytes for up to as many keys again whose event is no
    /// longer kept and that some subscriber waits for, and 130 bytes more with
    /// [`min_interval`](super::SharedOptions::min_interval). There are up to
    /// [`max_topics`](super::SharedOptions::max_topics) topics. A subscriber that keeps up has
    /// nothing. One that is behind has some 30 bytes for each key that waits for it, so 1,000
    /// keys take 30 kB of it at most, and 10,000 such subscribers 300 MB. What
    /// [`distinct`](super::SharedOptions::distinct) takes for the keys has a bound for all of the
    /// hub, see [`max_total_bytes`](super::SharedOptions::max_total_bytes).
    ///
    /// The function is called once for each event that is sent, however many subscribers there
    /// are, and not at all if there are none and the hub has no
    /// [`replay`](super::SharedOptions::replay). If it panics, so does sending the event, which
    /// nobody gets. Keys are compared and hashed
    /// while the topic is locked, so their `Eq` and `Hash` must not use the hub.
    pub fn latest_by_key<K, F>(max_keys: usize, key: F) -> Self
    where
        K: Hash + Eq + Send + Sync + 'static,
        F: Fn(&T) -> K + Send + Sync + 'static,
    {
        Self::LatestByKey(ByKey {
            max_keys: max_keys.max(1),
            key_of: KeyOf::new(key),
            events: PhantomData,
        })
    }
}

impl<T> Delivery<T> {
    /// The same without the type of the events.
    pub(super) fn into_mode(self) -> Mode {
        match self {
            Self::Every => Mode::Every,
            Self::Latest => Mode::Latest,
            Self::LatestByKey(ByKey {
                max_keys, key_of, ..
            }) => Mode::LatestByKey { max_keys, key_of },
        }
    }
}

impl<T> Clone for Delivery<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Every => Self::Every,
            Self::Latest => Self::Latest,
            Self::LatestByKey(by_key) => Self::LatestByKey(ByKey {
                max_keys: by_key.max_keys,
                key_of: by_key.key_of.clone(),
                events: PhantomData,
            }),
        }
    }
}

impl<T> Debug for Delivery<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Every => f.write_str("Every"),
            Self::Latest => f.write_str("Latest"),
            Self::LatestByKey(by_key) => Debug::fmt(by_key, f),
        }
    }
}

/// What [`Delivery::latest_by_key`] was given.
pub struct ByKey<T> {
    max_keys: usize,
    key_of: KeyOf,
    events: PhantomData<fn(&T)>,
}

impl<T> Debug for ByKey<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("LatestByKey")
            .field("max_keys", &self.max_keys)
            .finish_non_exhaustive()
    }
}

/// A [`Delivery`] without the type of the events, for all topics of a hub.
#[derive(Clone)]
pub(super) enum Mode {
    Every,
    Latest,
    LatestByKey { max_keys: usize, key_of: KeyOf },
}

impl Mode {
    /// What has the key of an event, if the events have any.
    pub(super) const fn key_of(&self) -> Option<&KeyOf> {
        match self {
            Self::Every | Self::Latest => None,
            Self::LatestByKey { key_of, .. } => Some(key_of),
        }
    }

    /// How many keys there may be in a topic.
    pub(super) const fn max_keys(&self) -> usize {
        match self {
            Self::Every | Self::Latest => 1,
            Self::LatestByKey { max_keys, .. } => *max_keys,
        }
    }
}

/// The keys that wait for one subscriber, by the numbers that the topic has for them.
///
/// The events are in the topic, where a newer one replaces an older one. So a line costs
/// nothing when an event is sent, but only when its subscriber looks for the next one.
#[derive(Default)]
pub(super) struct Line {
    queue: VecDeque<u64>,
    /// The same.
    keys: HashSet<u64>,
}

/// For so many keys a [`Line`] keeps its memory when they are gone.
const KEPT: usize = 16;

impl Line {
    /// Has a key wait after the others. `false` if it waits already, and keeps its place.
    pub(super) fn offer(&mut self, key: u64) -> bool {
        let is_new = self.keys.insert(key);
        if is_new {
            self.queue.push_back(key);
        }
        is_new
    }

    /// The key that has waited for the longest time.
    pub(super) fn take(&mut self) -> Option<u64> {
        let key = self.queue.pop_front()?;
        self.keys.remove(&key);
        self.give_back();
        Some(key)
    }

    /// Lets go of the keys that the topic has no event of any more, and says which.
    pub(super) fn retain(&mut self, is_there: impl Fn(u64) -> bool) -> Vec<u64> {
        let mut gone = Vec::new();
        self.queue.retain(|key| {
            let is_there = is_there(*key);
            if !is_there {
                gone.push(*key);
            }
            is_there
        });
        self.keys.retain(|key| is_there(*key));
        self.give_back();
        gone
    }

    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = u64> {
        self.queue.iter().copied()
    }

    /// Memory follows use. It is halved at least, so all of it costs no more than it did to
    /// fill it.
    fn give_back(&mut self) {
        let (len, room) = (self.queue.len(), self.queue.capacity());
        if room > KEPT && len <= room / 4 {
            let least = len.saturating_mul(2).max(KEPT);
            self.queue.shrink_to(least);
            self.keys.shrink_to(least);
        }
    }
}

/// What an event came to, as [`Distinct`] sees it.
pub(crate) trait Answer: Send + Sync {
    /// Whether it has errors.
    fn has_errors(&self) -> bool;

    /// Whether a client gets the same text. This compares all of it if it is as long.
    fn is_same(&self, other: &Self) -> bool;

    /// How long that is.
    fn len(&self) -> usize;

    /// How many times it is remembered, which starts with 0 and is only for this module.
    fn remembered(&self) -> &AtomicUsize;
}

/// The answers that a subscriber was sent last, so that it does not get the same again.
///
/// It keeps the answers and compares their text. A hash would be smaller, but if two differing
/// answers had the same one, the subscriber would not hear of a change. The answers are those
/// that a group has together: what is kept is a link to each, and there is one text for all
/// members that were sent the same event. To compare two that differ ends where they do, and
/// one that is the same is not sent, which costs more.
///
/// For [`Delivery::LatestByKey`] it knows the last answer of each key, for as many keys as may
/// wait. If there are more, it forgets the one that was sent the longest ago, whose next answer
/// is then sent in any case.
///
/// So it does if they are too long together. For this bound, and for whether it has the most of
/// all, each answer counts with all of its length: what others remember does not change what
/// this one can. In the sum of the hub the text is there once, however many remember it. What a
/// key takes counts for each of them.
pub(crate) struct Distinct<P: Answer + 'static>(Arc<Memory<P>>);

/// What a key takes, with its places in the two maps and what these have in reserve.
const KEY: usize = 150;

/// Only its subscriber adds something, but others may need the room.
struct Memory<P: Answer> {
    known: Mutex<Known<P>>,
    max_keys: usize,
    max_bytes: usize,
    share: Share,
}

struct Known<P> {
    /// For the events without a key.
    last: Option<Arc<P>>,
    by_key: Option<Box<LastByKey<P>>>,
}

struct LastByKey<P> {
    /// When its answer was sent.
    sent: HashMap<ConflationKey, u64>,
    by_time: BTreeMap<u64, (ConflationKey, Arc<P>)>,
    time: u64,
}

/// What is not remembered any more. It is dropped when nothing is locked, as a key is of the
/// application.
type Forgotten<P> = (Option<ConflationKey>, Arc<P>);

/// How much an answer has of what its subscriber may remember.
fn room_of<P: Answer>(has_key: bool, answer: &P) -> usize {
    let key = if has_key { KEY } else { 0 };
    answer.len().saturating_add(key)
}

impl<P: Answer + 'static> Distinct<P> {
    pub(super) fn new(max_keys: usize, max_bytes: usize, budget: &Arc<Budget>) -> Self {
        Self(Arc::new_cyclic(|own: &Weak<Memory<P>>| Memory {
            known: Mutex::new(Known {
                last: None,
                by_key: None,
            }),
            max_keys,
            max_bytes,
            share: Share::new(budget, own.clone()),
        }))
    }

    /// Whether the subscriber is to be sent this answer, which counts as sent then. One with
    /// errors always is, and so is the first one after it.
    pub(crate) fn changed(&mut self, key: Option<&ConflationKey>, answer: &Arc<P>) -> bool {
        let memory = &*self.0;
        let budget = memory.share.budget();
        let (_older, mut more);
        {
            let mut known = memory.known();
            // One that is not sent does not make the last one any newer: the keys that get
            // something are those to know.
            if is_known(known.last(key), answer) {
                return false;
            }
            let mut older = known.remove(key);
            memory.let_go_of(older.as_ref());
            if answer.has_errors() {
                _older = older;
                return true;
            }
            let room = room_of(key.is_some(), &**answer);
            if room > memory.share.longest(memory.max_bytes) {
                budget.refuse();
                _older = older;
                return true;
            }
            more = Vec::new();
            loop {
                let is_too_long = memory.share.bytes() > memory.max_bytes - room;
                if !is_too_long && (key.is_none() || known.keys() < memory.max_keys) {
                    break;
                }
                let Some(oldest) = known.pop() else {
                    break;
                };
                memory.let_go_of(Some(&oldest));
                if is_too_long {
                    budget.refuse();
                }
                // Without room for others this is nearly always one.
                match older {
                    None => older = Some(oldest),
                    Some(_) => more.push(oldest),
                }
            }
            known.add(key, answer);
            memory.hold(room, key.is_some(), answer);
            _older = older;
        }
        budget.make_room();
        true
    }

    /// The subscriber was sent something else, so the next answer is news in any case.
    pub(crate) fn forget(&mut self, key: Option<&ConflationKey>) {
        let mut known = self.0.known();
        let older = known.remove(key);
        self.0.let_go_of(older.as_ref());
        drop(known);
    }
}

impl<P: Answer> Memory<P> {
    fn known(&self) -> MutexGuard<'_, Known<P>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hold(&self, room: usize, has_key: bool, answer: &P) {
        self.share.hold(room);
        let is_first = answer.remembered().fetch_add(1, Ordering::AcqRel) == 0;
        let of_answer = if is_first { answer.len() } else { 0 };
        self.share.count(of_answer + if has_key { KEY } else { 0 });
    }

    fn let_go_of(&self, forgotten: Option<&Forgotten<P>>) {
        let Some((key, answer)) = forgotten else {
            return;
        };
        let is_last = answer.remembered().fetch_sub(1, Ordering::AcqRel) == 1;
        let of_answer = if is_last { answer.len() } else { 0 };
        self.share
            .uncount(of_answer + if key.is_some() { KEY } else { 0 });
        self.share.give_back(room_of(key.is_some(), &**answer));
    }
}

impl<P: Answer> Holder for Memory<P> {
    fn let_go(&self, bytes: usize) {
        let mut known = self.known();
        if self.share.bytes() < bytes || !self.share.budget().is_over() {
            return;
        }
        let oldest = known.pop();
        self.let_go_of(oldest.as_ref());
        drop(known);
        if oldest.is_some() {
            self.share.budget().refuse();
        }
    }
}

impl<P: Answer> Drop for Memory<P> {
    fn drop(&mut self) {
        while let Some(oldest) = {
            let mut known = self.known();
            known.pop()
        } {
            self.let_go_of(Some(&oldest));
        }
    }
}

fn is_known<P: Answer>(last: Option<&Arc<P>>, answer: &Arc<P>) -> bool {
    !answer.has_errors()
        && last.is_some_and(|last| Arc::ptr_eq(last, answer) || last.is_same(answer))
}

/// What is called of a key can panic, so it comes before anything is changed.
impl<P> Known<P> {
    fn last(&self, key: Option<&ConflationKey>) -> Option<&Arc<P>> {
        let Some(key) = key else {
            return self.last.as_ref();
        };
        let by_key = self.by_key.as_ref()?;
        let (_, answer) = by_key.by_time.get(by_key.sent.get(key)?)?;
        Some(answer)
    }

    fn keys(&self) -> usize {
        self.by_key.as_ref().map_or(0, |it| it.by_time.len())
    }

    fn remove(&mut self, key: Option<&ConflationKey>) -> Option<Forgotten<P>> {
        let Some(key) = key else {
            return self.last.take().map(|answer| (None, answer));
        };
        let by_key = self.by_key.as_mut()?;
        let time = by_key.sent.remove(key)?;
        let (key, answer) = by_key.by_time.remove(&time)?;
        Some((Some(key), answer))
    }

    /// What was sent the longest ago.
    fn pop(&mut self) -> Option<Forgotten<P>> {
        let Some(by_key) = &mut self.by_key else {
            return self.last.take().map(|answer| (None, answer));
        };
        let oldest = by_key.by_time.first_entry()?;
        by_key.sent.remove(&oldest.get().0);
        let (key, answer) = oldest.remove();
        Some((Some(key), answer))
    }

    /// For a key that it does not know.
    fn add(&mut self, key: Option<&ConflationKey>, answer: &Arc<P>) {
        let Some(key) = key else {
            self.last = Some(answer.clone());
            return;
        };
        let by_key = self.by_key.get_or_insert_with(|| {
            Box::new(LastByKey {
                sent: HashMap::default(),
                by_time: BTreeMap::new(),
                time: 0,
            })
        });
        // It does not come to its end.
        by_key.time = by_key.time.wrapping_add(1);
        by_key.sent.insert(key.clone(), by_key.time);
        by_key
            .by_time
            .insert(by_key.time, (key.clone(), answer.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_all(line: &mut Line) -> Vec<u64> {
        std::iter::from_fn(|| line.take()).collect()
    }

    #[test]
    fn a_key_waits_in_the_place_that_it_had_first() {
        let mut line = Line::default();
        for (key, is_new) in [(1, true), (2, true), (1, false), (3, true), (2, false)] {
            assert_eq!(line.offer(key), is_new);
        }
        assert_eq!(line.take(), Some(1));
        // It was taken, so it waits anew, after the others.
        assert!(line.offer(1));
        assert!(!line.offer(3));
        assert_eq!(take_all(&mut line), [2, 3, 1]);
        assert!(line.is_empty());
    }

    #[test]
    fn a_key_with_many_events_neither_jumps_nor_starves() {
        let mut line = Line::default();
        for key in [1, 9, 2] {
            line.offer(key);
        }
        // It comes again before each of the others is taken.
        let mut taken = Vec::new();
        for _ in 0..4 {
            line.offer(9);
            taken.extend(line.take());
        }
        assert_eq!(taken, [1, 9, 2, 9]);
        assert_eq!(line.take(), None);
    }

    #[test]
    fn keys_that_are_gone_are_counted() {
        let mut line = Line::default();
        for key in 0..10 {
            line.offer(key);
        }
        assert_eq!(line.retain(|key| key % 3 == 0), [1, 2, 4, 5, 7, 8]);
        assert!(line.retain(|_| true).is_empty());
        // One that is gone can come again.
        assert!(line.offer(1));
        assert_eq!(take_all(&mut line), [0, 3, 6, 9, 1]);
    }

    #[test]
    fn memory_follows_use() {
        let memory = |line: &Line| [line.queue.capacity(), line.keys.capacity()];
        let mut line = Line::default();
        assert_eq!(memory(&line), [0, 0]);
        (0..5_000).for_each(|key| assert!(line.offer(key)));
        assert!(memory(&line).iter().all(|room| *room >= 5_000));
        for key in 0..4_990 {
            assert_eq!(line.take(), Some(key));
        }
        // Also if some are always left.
        assert!(memory(&line).iter().all(|room| *room < 100));
        assert_eq!(take_all(&mut line), (4_990..5_000).collect::<Vec<_>>());
        let empty = memory(&line);
        assert!(empty.iter().all(|room| *room < 50));
        // Few keys at once take no new memory, nor give any back.
        for _ in 0..200 {
            (0..10).for_each(|key| assert!(line.offer(key)));
            assert_eq!(take_all(&mut line), (0..10).collect::<Vec<_>>());
            assert_eq!(memory(&line)[0], empty[0]);
            assert!(memory(&line)[1] < 50);
        }
        (0..5_000).for_each(|key| assert!(line.offer(key)));
        assert_eq!(line.retain(|key| key < 10).len(), 4_990);
        assert!(memory(&line).iter().all(|room| *room < 100));
    }

    struct Said {
        text: &'static str,
        is_error: bool,
        remembered: AtomicUsize,
    }

    impl Answer for Said {
        fn has_errors(&self) -> bool {
            self.is_error
        }

        fn is_same(&self, other: &Self) -> bool {
            self.text == other.text
        }

        fn len(&self) -> usize {
            self.text.len()
        }

        fn remembered(&self) -> &AtomicUsize {
            &self.remembered
        }
    }

    fn said(text: &'static str) -> Arc<Said> {
        Arc::new(Said {
            text,
            is_error: text.starts_with('!'),
            remembered: AtomicUsize::new(0),
        })
    }

    fn distinct(max_keys: usize) -> Distinct<Said> {
        Distinct::new(max_keys, 5_000, &Budget::new(10_000))
    }

    #[test]
    fn the_same_answer_is_not_sent_again() {
        let mut distinct = distinct(1);
        for (text, is_sent) in [
            ("1", true),
            ("1", false),
            ("2", true),
            ("2", false),
            ("1", true),
            // An error is always sent, and what comes after it is news again.
            ("!", true),
            ("!", true),
            ("1", true),
            ("1", false),
        ] {
            assert_eq!(distinct.changed(None, &said(text)), is_sent, "{text}");
        }
        let one = said("3");
        assert!(distinct.changed(None, &one));
        assert!(!distinct.changed(None, &one));
        assert_eq!(Arc::strong_count(&one), 2);
        distinct.forget(None);
        assert!(distinct.changed(None, &one));
    }

    #[test]
    fn answers_are_compared_with_those_of_their_key() {
        let mut distinct = distinct(2);
        for (article, text, is_sent) in [
            ("a", "1", true),
            ("b", "1", true),
            ("a", "1", false),
            ("b", "2", true),
            ("a", "!", true),
            ("b", "2", false),
            ("a", "1", true),
            ("a", "1", false),
        ] {
            let key = ConflationKey::new(article);
            let changed = distinct.changed(Some(&key), &said(text));
            assert_eq!(changed, is_sent, "{article} {text}");
        }
    }

    #[test]
    fn answers_are_kept_for_as_many_keys_as_may_wait() {
        let mut distinct = distinct(3);
        let mut changed = |article: &str, text| {
            let key = ConflationKey::new(article.to_owned());
            let changed = distinct.changed(Some(&key), &said(text));
            let known = distinct.0.known();
            let by_key = known.by_key.as_ref().unwrap();
            assert!(by_key.sent.len() <= 3);
            assert_eq!(by_key.sent.len(), by_key.by_time.len());
            changed
        };
        assert!(["a", "b", "c"].iter().all(|key| changed(key, "1")));
        assert!(!["a", "b", "c"].iter().any(|key| changed(key, "1")));
        assert!(changed("a", "2"));
        // `b` was sent something the longest ago.
        assert!(changed("d", "1"));
        assert!(!changed("a", "2"));
        assert!(!changed("c", "1"));
        assert!(!changed("d", "1"));
        // It is sent once more than needed, and never less often.
        assert!(changed("b", "1"));
        for number in 0..100 {
            assert!(changed(&number.to_string(), "1"));
        }
    }

    /// For the hub an answer counts once, however many remember it, and for as long as one does.
    /// For each of them it counts in full.
    #[test]
    fn who_remembers_an_answer_has_the_room_for_it() {
        let budget = Budget::new(1_000);
        let mut all = [(); 2].map(|()| Distinct::new(1, 5, &budget));
        let four = said("four");
        assert!(all.iter_mut().all(|one| one.changed(None, &four)));
        assert_eq!(budget.bytes(), 4);
        assert!(!all.iter_mut().any(|one| one.changed(None, &said("four"))));
        let [one, other] = &mut all;
        // The other one still has it, which costs this one nothing.
        for text in ["five5", "2+", "1"] {
            assert!(one.changed(None, &said(text)));
            assert!(!one.changed(None, &said(text)));
            assert_eq!(budget.bytes(), 4 + text.len());
        }
        assert_eq!(budget.refused(), 0);
        // One that is too long is sent each time.
        assert!(other.changed(None, &said("sixsix")));
        assert!(other.changed(None, &said("sixsix")));
        assert_eq!((budget.bytes(), budget.refused()), (1, 2));
        drop(all);
        assert_eq!(budget.bytes(), 0);
    }

    /// The oldest go, and no more of them than there has to.
    #[test]
    fn the_keys_of_a_subscriber_share_its_room() {
        let budget = Budget::new(5_000);
        let mut one = Distinct::new(100, 2 * KEY + 10, &budget);
        let mut changed = |key: u8, text| one.changed(Some(&ConflationKey::new(key)), &said(text));
        assert!(changed(1, "five5"));
        assert!(changed(2, "five5"));
        // All of it is taken.
        assert!(!changed(1, "five5"));
        assert!(changed(3, "five5"));
        assert_eq!(budget.bytes(), 2 * KEY + 10);
        assert!(!changed(2, "five5"));
        assert!(!changed(3, "five5"));
        assert!(changed(1, "five5"));
        assert_eq!(budget.refused(), 2);
        drop(one);
        assert_eq!(budget.bytes(), 0);
    }

    /// If there is too much in all, it is not the one that comes last that has no room.
    #[test]
    fn who_remembers_the_most_forgets_the_oldest() {
        let budget = Budget::new(5 * KEY + 50);
        let mut all = [(); 2].map(|()| Distinct::new(100, 5_000, &budget));
        let key = ConflationKey::new::<u8>;
        for number in 0..4 {
            assert!(all[0].changed(Some(&key(number)), &said("1")));
        }
        assert_eq!(budget.refused(), 0);
        for number in 0..2 {
            assert!(all[1].changed(Some(&key(number)), &said("2")));
        }
        assert_eq!(budget.refused(), 1);
        assert!((0..2).all(|number| !all[1].changed(Some(&key(number)), &said("2"))));
        assert!((1..4).all(|number| !all[0].changed(Some(&key(number)), &said("1"))));
        assert!(all[0].changed(Some(&key(0)), &said("1")));
        assert!(!budget.is_over());
        drop(all);
        assert_eq!(budget.bytes(), 0);
    }

    #[test]
    fn a_delivery_says_what_it_is() {
        assert_eq!(format!("{:?}", Delivery::<u8>::Every), "Every");
        assert_eq!(format!("{:?}", Delivery::<u8>::Latest), "Latest");
        let by_key = Delivery::latest_by_key(7, |event: &u8| *event);
        assert_eq!(
            format!("{:?}", by_key.clone()),
            "LatestByKey { max_keys: 7, .. }"
        );
        let mode = by_key.into_mode();
        assert_eq!((mode.max_keys(), mode.key_of().is_some()), (7, true));
        for unkeyed in [Mode::Every, Mode::Latest] {
            assert_eq!((unkeyed.max_keys(), unkeyed.key_of().is_none()), (1, true));
        }
    }

    /// A hub is used from many threads.
    #[test]
    fn all_of_it_goes_to_other_threads() {
        fn check<T: Send + Sync>() {}
        check::<Delivery<std::cell::Cell<u8>>>();
        check::<(Mode, Line, Distinct<Said>)>();
    }
}
