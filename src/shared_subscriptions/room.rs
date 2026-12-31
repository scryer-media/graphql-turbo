// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which events a subscriber that is behind is still sent.
//!
//! A [`Delivery`] says it for a hub. Each subscriber has a [`Room`], where events wait before
//! they are resolved, so what is replaced there costs no answer. After an event is resolved,
//! [`Distinct`] knows whether the subscriber has that answer already.
//!
//! The key of an event is found once for all subscribers, by the [`Keys`] of a topic. What a
//! room knows of it is a number. So nothing here is made for each type of events or keys but
//! the function that asks the application for the key.

#![cfg(feature = "resolvers")]
#![cfg_attr(not(test), expect(dead_code, reason = "no hub has a room yet"))]

use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    fmt::{self, Debug, Formatter},
    hash::{Hash, Hasher},
    marker::PhantomData,
    mem::replace,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use super::topic::AnyEvent;
use crate::hash::HashMap;

/// Which events a subscriber gets that is slower than they are sent.
///
/// One that keeps up gets all of them in any case.
#[non_exhaustive]
pub(crate) enum Delivery<T> {
    /// All events, in their order. What becomes of a subscriber that is too far behind is
    /// said by [`Lag`](super::Lag).
    Every,
    /// Only the newest event waits for a subscriber. It is not sent those before that it has
    /// not taken. For events that each say all there is to know, such as a state.
    Latest,
    /// Only the newest event of each key waits, see [`Delivery::latest_by_key`].
    LatestByKey(ByKey<T>),
}

impl<T: 'static> Delivery<T> {
    /// Only the newest event of each key waits for a subscriber, such as the last price of each
    /// article.
    ///
    /// The keys are sent in the order in which they began to wait. An event that replaces an
    /// older one of its key takes the place of that, so a key with many events neither goes
    /// before the others nor holds them up.
    ///
    /// Events of up to `max_keys` keys wait for a subscriber; 0 is 1. If there is one more, its
    /// subscription ends with an error, as nothing says which of them it can do without. No
    /// memory is reserved.
    ///
    /// The function is called once for each event that is sent while there are subscribers,
    /// however many these are. If it panics, so does sending the event, which nobody gets.
    pub(crate) fn latest_by_key<K, F>(max_keys: usize, key: F) -> Self
    where
        K: Hash + Eq + Send + 'static,
        F: Fn(&T) -> K + Send + Sync + 'static,
    {
        let key_of = move |event: &AnyEvent, table: &Mutex<Table>| {
            let key = key(event.downcast_ref()?);
            Some(find(table, &key).unwrap_or_else(|| add(table, Box::new(key))))
        };
        Self::LatestByKey(ByKey {
            max_keys: max_keys.max(1),
            key_of: Arc::new(key_of),
            events: PhantomData,
        })
    }

    /// The same without the type of the events.
    pub(crate) fn into_mode(self) -> Mode {
        match self {
            Self::Every => Mode::Every,
            Self::Latest => Mode::Latest,
            Self::LatestByKey(ByKey {
                max_keys, key_of, ..
            }) => Mode::LatestByKey { max_keys, key_of },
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
pub(crate) struct ByKey<T> {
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

/// Finds the key of an event in a table. `None` if the event has another type than the hub.
type KeyOf = Arc<dyn Fn(&AnyEvent, &Mutex<Table>) -> Option<Key> + Send + Sync>;

/// A [`Delivery`] without the type of the events, for all topics of a hub.
#[derive(Clone)]
pub(crate) enum Mode {
    Every,
    Latest,
    LatestByKey { max_keys: usize, key_of: KeyOf },
}

impl Mode {
    /// The keys of one topic, if they matter.
    pub(crate) fn keys(&self) -> Option<Keys> {
        match self {
            Self::Every | Self::Latest => None,
            Self::LatestByKey { key_of, .. } => Some(Keys {
                key_of: key_of.clone(),
                table: Mutex::default(),
            }),
        }
    }

    /// The room of one subscriber.
    pub(crate) fn room<E: Clone>(&self) -> Room<E> {
        let waiting = match self {
            Self::Every => Waiting::Elsewhere,
            Self::Latest => Waiting::One(None),
            Self::LatestByKey { max_keys, .. } => Waiting::ByKey(Box::new(Line {
                first: 0,
                queue: VecDeque::new(),
                places: HashMap::default(),
                max: *max_keys,
            })),
        };
        Room {
            waiting,
            skipped: 0,
        }
    }

    /// What one subscriber was sent, if it is not to get the same again.
    pub(crate) fn distinct<P: Answer>(&self) -> Distinct<P> {
        Distinct {
            last: None,
            by_key: None,
            max_keys: match self {
                Self::Every | Self::Latest => 1,
                Self::LatestByKey { max_keys, .. } => *max_keys,
            },
        }
    }
}

/// The key of an event, as its topic knows it. Two are equal if the keys of the application
/// are, for as long as someone has either of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key(Arc<u64>);

impl Key {
    /// 0 is no key.
    fn number(key: Option<&Self>) -> u64 {
        key.map_or(0, |key| *key.0)
    }
}

/// A key of the application.
trait AnyKey: Any + Send {
    fn is_same(&self, other: &dyn AnyKey) -> bool;
    fn hash_to(&self, state: &mut dyn Hasher);
}

impl<K: Hash + Eq + Any + Send> AnyKey for K {
    fn is_same(&self, other: &dyn AnyKey) -> bool {
        let other: &dyn Any = other;
        other.downcast_ref::<K>() == Some(self)
    }

    fn hash_to(&self, mut state: &mut dyn Hasher) {
        self.hash(&mut state);
    }
}

impl PartialEq for dyn AnyKey {
    fn eq(&self, other: &Self) -> bool {
        self.is_same(other)
    }
}

impl Eq for dyn AnyKey {}

impl Hash for dyn AnyKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash_to(state);
    }
}

/// The keys of the events of a topic that someone still needs.
///
/// Code of the application runs in here, so the topic is not to be locked meanwhile.
pub(crate) struct Keys {
    key_of: KeyOf,
    table: Mutex<Table>,
}

impl Keys {
    /// The key of an event, which allocates only for one that nobody has. `None` if it is no
    /// event of this topic.
    pub(crate) fn of(&self, event: &AnyEvent) -> Option<Key> {
        (self.key_of)(event, &self.table)
    }

    /// Lets go of the keys that nobody has, for when the last subscriber is gone. While events
    /// are sent this happens by itself.
    pub(crate) fn release(&self) {
        let gone = locked(&self.table).sweep();
        drop(gone);
    }
}

/// The keys of one topic, by those of the application.
#[derive(Default)]
pub(super) struct Table {
    keys: HashMap<Box<dyn AnyKey>, Key>,
    /// The last number of a key.
    last: u64,
    /// How often a key was asked for since the last sweep, and how often it may be.
    asked: usize,
    sweep_after: usize,
}

type Gone = Vec<(Box<dyn AnyKey>, Key)>;

impl Table {
    /// Sweeps after as many events as there were keys, so that it is little for each of them.
    fn sweep_at_times(&mut self) -> Gone {
        self.asked = self.asked.saturating_add(1);
        match self.asked > self.sweep_after.max(64) {
            true => self.sweep(),
            false => Gone::new(),
        }
    }

    /// Takes out what nobody has. The keys are to be dropped once this is not locked.
    fn sweep(&mut self) -> Gone {
        // Nobody else has a key that is only in here, and it is given out only by this.
        let gone = self
            .keys
            .extract_if(|_, key| Arc::strong_count(&key.0) == 1);
        let gone = gone.collect();
        self.asked = 0;
        self.sweep_after = self.keys.len();
        self.keys.shrink_to(self.sweep_after.saturating_mul(2));
        gone
    }
}

/// The table is whole wherever a key could panic.
fn locked(table: &Mutex<Table>) -> MutexGuard<'_, Table> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

fn find(table: &Mutex<Table>, key: &dyn AnyKey) -> Option<Key> {
    let (found, _gone);
    {
        let mut table = locked(table);
        found = table.keys.get(key).cloned();
        _gone = table.sweep_at_times();
    }
    found
}

fn add(table: &Mutex<Table>, key: Box<dyn AnyKey>) -> Key {
    let mut table = locked(table);
    // Someone else may have been faster.
    if let Some(known) = table.keys.get(&*key) {
        return known.clone();
    }
    // It does not come to its end, and 0 is no key.
    table.last = table.last.wrapping_add(1);
    let new = Key(Arc::new(table.last));
    table.keys.insert(key, new.clone());
    new
}

/// The events that wait for one subscriber.
///
/// `E` is a handle to an event, of which each room that keeps it has a clone.
pub(crate) struct Room<E> {
    waiting: Waiting<E>,
    skipped: u64,
}

enum Waiting<E> {
    /// The hub has the events in their order.
    Elsewhere,
    One(Option<E>),
    ByKey(Box<Line<E>>),
}

/// The events of [`Delivery::LatestByKey`], one for each key.
struct Line<E> {
    /// The number of the place that is first. A key keeps the number of its place.
    first: u64,
    queue: VecDeque<Waited<E>>,
    /// By the numbers of the keys.
    places: HashMap<u64, u64>,
    max: usize,
}

/// What a room comes to with an event.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum Offered<E> {
    /// It is not kept here, as all events are sent: the subscriber takes it from the hub.
    Passed,
    /// It waits.
    Accepted,
    /// It waits in the place of this older one, which the subscriber does not get. To drop
    /// that may run code of the application.
    Replaced(E),
    /// It has a new key, and events of as many keys as may be wait already. Nothing in the
    /// room has changed. The subscription cannot go on without an event that it should get.
    Overflow,
}

/// An event that has waited.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Waited<E> {
    pub(crate) event: E,
    /// What it was offered with.
    pub(crate) key: Option<Key>,
}

impl<E: Clone> Room<E> {
    /// Lets an event wait, with the key that [`Keys::of`] has for it. The events without one
    /// are as those of one more key.
    pub(crate) fn offer(&mut self, event: &E, key: Option<&Key>) -> Offered<E> {
        let offered = match &mut self.waiting {
            Waiting::Elsewhere => return Offered::Passed,
            Waiting::One(one) => match one.replace(event.clone()) {
                Some(older) => Offered::Replaced(older),
                None => Offered::Accepted,
            },
            Waiting::ByKey(line) => line.offer(event, key),
        };
        if !matches!(offered, Offered::Accepted) {
            self.skip(1);
        }
        offered
    }

    /// The event that the subscriber gets next. There is never one with [`Delivery::Every`].
    pub(crate) fn take(&mut self) -> Option<Waited<E>> {
        match &mut self.waiting {
            Waiting::Elsewhere => None,
            Waiting::One(one) => one.take().map(|event| Waited { event, key: None }),
            Waiting::ByKey(line) => line.take(),
        }
    }

    /// How many events wait here.
    pub(crate) fn len(&self) -> usize {
        match &self.waiting {
            Waiting::Elsewhere => 0,
            Waiting::One(one) => usize::from(one.is_some()),
            Waiting::ByKey(line) => line.queue.len(),
        }
    }

    /// Counts events that the subscriber does not get because of something else, such as
    /// [`Lag::Skip`](super::Lag::Skip).
    pub(crate) fn skip(&mut self, events: u64) {
        self.skipped = self.skipped.saturating_add(events);
    }

    /// How many events the subscriber did not get since [`Room::take_skipped`].
    pub(crate) fn skipped(&self) -> u64 {
        self.skipped
    }

    /// The same, and starts to count anew.
    pub(crate) fn take_skipped(&mut self) -> u64 {
        replace(&mut self.skipped, 0)
    }
}

/// For so many events a [`Line`] keeps its memory when they are gone.
const KEPT: usize = 16;

impl<E: Clone> Line<E> {
    fn offer(&mut self, event: &E, key: Option<&Key>) -> Offered<E> {
        let number = Key::number(key);
        if let Some(place) = self.places.get(&number)
            && let Some(waited) = self.queue.get_mut(place.wrapping_sub(self.first) as usize)
        {
            return Offered::Replaced(replace(&mut waited.event, event.clone()));
        }
        if self.queue.len() >= self.max {
            return Offered::Overflow;
        }
        let place = self.first.wrapping_add(self.queue.len() as u64);
        self.places.insert(number, place);
        self.queue.push_back(Waited {
            event: event.clone(),
            key: key.cloned(),
        });
        Offered::Accepted
    }

    fn take(&mut self) -> Option<Waited<E>> {
        let waited = self.queue.pop_front()?;
        self.first = self.first.wrapping_add(1);
        self.places.remove(&Key::number(waited.key.as_ref()));
        // Memory follows use. It is halved at least, so all of it costs no more than it did
        // to fill it.
        let (len, room) = (self.queue.len(), self.queue.capacity());
        if room > KEPT && len <= room / 4 {
            let least = len.saturating_mul(2).max(KEPT);
            self.queue.shrink_to(least);
            self.places.shrink_to(least);
        }
        Some(waited)
    }
}

/// What an event came to, as [`Distinct`] sees it.
pub(crate) trait Answer {
    /// Whether it has errors.
    fn has_errors(&self) -> bool;

    /// Whether a client gets the same text. This compares all of it if it is as long.
    fn is_same(&self, other: &Self) -> bool;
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
pub(crate) struct Distinct<P> {
    /// For the events without a key.
    last: Option<Arc<P>>,
    by_key: Option<Box<LastByKey<P>>>,
    max_keys: usize,
}

struct LastByKey<P> {
    /// By the numbers of the keys.
    sent: HashMap<u64, Sent<P>>,
    /// The numbers of the keys, by when an answer was sent.
    by_time: BTreeMap<u64, u64>,
    time: u64,
}

struct Sent<P> {
    /// As long as it is here, the key has the same number.
    _key: Key,
    time: u64,
    answer: Arc<P>,
}

impl<P: Answer> Distinct<P> {
    /// Whether the subscriber is to be sent this answer, which counts as sent then. One with
    /// errors always is, and so is the first one after it.
    pub(crate) fn changed(&mut self, key: Option<&Key>, answer: &Arc<P>) -> bool {
        let Some(key) = key else {
            if is_known(self.last.as_ref(), answer) {
                return false;
            }
            self.last = (!answer.has_errors()).then(|| answer.clone());
            return true;
        };
        let by_key = self.by_key.get_or_insert_with(|| {
            Box::new(LastByKey {
                sent: HashMap::default(),
                by_time: BTreeMap::new(),
                time: 0,
            })
        });
        by_key.changed(key, answer, self.max_keys)
    }
}

fn is_known<P: Answer>(last: Option<&Arc<P>>, answer: &Arc<P>) -> bool {
    !answer.has_errors()
        && last.is_some_and(|last| Arc::ptr_eq(last, answer) || last.is_same(answer))
}

impl<P: Answer> LastByKey<P> {
    fn changed(&mut self, key: &Key, answer: &Arc<P>, max: usize) -> bool {
        let number = *key.0;
        // One that is not sent does not make the last one any newer: the keys that get
        // something are those to know.
        if is_known(self.sent.get(&number).map(|sent| &sent.answer), answer) {
            return false;
        }
        if let Some(older) = self.sent.remove(&number) {
            self.by_time.remove(&older.time);
        }
        if answer.has_errors() {
            return true;
        }
        if self.sent.len() >= max
            && let Some((_, oldest)) = self.by_time.pop_first()
        {
            self.sent.remove(&oldest);
        }
        // It does not come to its end.
        self.time = self.time.wrapping_add(1);
        self.by_time.insert(self.time, number);
        self.sent.insert(
            number,
            Sent {
                _key: key.clone(),
                time: self.time,
                answer: answer.clone(),
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct Price {
        article: String,
        cents: u32,
    }

    fn price(article: &str, cents: u32) -> AnyEvent {
        let article = article.to_owned();
        Arc::new(Price { article, cents })
    }

    fn by_article(max: usize) -> Mode {
        Delivery::latest_by_key(max, |price: &Price| price.article.clone()).into_mode()
    }

    /// A room of events that are numbers, with the keys of their topic.
    struct Reader {
        keys: Option<Keys>,
        room: Room<AnyEvent>,
    }

    impl Reader {
        fn new(mode: &Mode) -> Self {
            Self {
                keys: mode.keys(),
                room: mode.room(),
            }
        }

        fn offer(&mut self, article: &str, cents: u32) -> Offered<u32> {
            let event = price(article, cents);
            let key = self.keys.as_ref().and_then(|keys| keys.of(&event));
            match self.room.offer(&event, key.as_ref()) {
                Offered::Passed => Offered::Passed,
                Offered::Accepted => Offered::Accepted,
                Offered::Replaced(older) => Offered::Replaced(cents_of(&older)),
                Offered::Overflow => Offered::Overflow,
            }
        }

        fn take(&mut self) -> Option<u32> {
            self.room.take().map(|waited| cents_of(&waited.event))
        }

        fn take_all(&mut self) -> Vec<u32> {
            std::iter::from_fn(|| self.take()).collect()
        }
    }

    fn cents_of(event: &AnyEvent) -> u32 {
        event.downcast_ref::<Price>().unwrap().cents
    }

    use Offered::{Accepted, Overflow, Passed, Replaced};

    #[test]
    fn every_event_is_left_to_the_hub() {
        let mut room = Mode::Every.room::<Arc<u8>>();
        let event = Arc::new(1);
        assert_eq!(room.offer(&event, None), Passed);
        assert_eq!(Arc::strong_count(&event), 1);
        assert_eq!((room.take(), room.len(), room.skipped()), (None, 0, 0));
        assert!(Mode::Every.keys().is_none());
        assert!(matches!(room.waiting, Waiting::Elsewhere));
    }

    #[test]
    fn only_the_newest_waits() {
        let mut reader = Reader::new(&Delivery::<Price>::Latest.into_mode());
        assert!(reader.keys.is_none());
        assert_eq!(reader.offer("a", 1), Accepted);
        assert_eq!(reader.take(), Some(1));
        assert_eq!(reader.take(), None);
        assert_eq!(reader.offer("a", 2), Accepted);
        assert_eq!(reader.offer("b", 3), Replaced(2));
        assert_eq!(reader.offer("a", 4), Replaced(3));
        assert_eq!((reader.room.len(), reader.room.skipped()), (1, 2));
        assert_eq!(reader.take_all(), [4]);
        assert_eq!(reader.room.len(), 0);
    }

    #[test]
    fn the_newest_of_each_key_waits_in_the_place_of_the_first() {
        let mut reader = Reader::new(&by_article(3));
        assert_eq!(reader.offer("a", 1), Accepted);
        assert_eq!(reader.offer("b", 2), Accepted);
        assert_eq!(reader.offer("a", 3), Replaced(1));
        assert_eq!(reader.offer("c", 4), Accepted);
        assert_eq!(reader.offer("b", 5), Replaced(2));
        assert_eq!(reader.room.len(), 3);
        assert_eq!(reader.take(), Some(3));
        // It was taken, so it waits anew, after the others.
        assert_eq!(reader.offer("a", 6), Accepted);
        assert_eq!(reader.offer("c", 7), Replaced(4));
        assert_eq!(reader.take_all(), [5, 7, 6]);
        assert_eq!(reader.room.skipped(), 3);
    }

    #[test]
    fn a_key_with_many_events_neither_jumps_nor_starves() {
        let mut reader = Reader::new(&by_article(4));
        for (article, cents) in [("a", 1), ("hot", 2), ("b", 3)] {
            assert_eq!(reader.offer(article, cents), Accepted);
        }
        // It comes again before each of the others is taken.
        let mut taken = Vec::new();
        for cents in 10..14 {
            let _ = reader.offer("hot", cents);
            taken.extend(reader.take());
        }
        assert_eq!(taken, [1, 11, 3, 13]);
        assert_eq!(reader.take(), None);
    }

    /// Each length of the queue, up to one more than there may be.
    #[test]
    fn one_key_too_many_is_an_overflow() {
        for (max, most) in [(0, 1), (1, 1), (2, 2), (5, 5)] {
            for len in 0..=most + 1 {
                let mut reader = Reader::new(&by_article(max));
                let expected: Vec<u32> = (0..len.min(most)).collect();
                for cents in 0..len {
                    let offered = reader.offer(&cents.to_string(), cents);
                    assert_eq!(offered, if cents < most { Accepted } else { Overflow });
                }
                assert_eq!(reader.room.len(), expected.len());
                assert_eq!(reader.room.skipped(), u64::from(len > most));
                if len > 0 {
                    // A key that waits is no new one.
                    assert_eq!(reader.offer("0", 0), Replaced(0));
                }
                assert_eq!(reader.take_all(), expected, "{len} of {most}");
                assert_eq!(reader.offer("new", 9), Accepted);
            }
        }
    }

    #[test]
    fn what_is_skipped_is_counted_until_it_is_told() {
        let mut reader = Reader::new(&Mode::Latest);
        for cents in 0..5 {
            let _ = reader.offer("a", cents);
        }
        assert_eq!(reader.room.skipped(), 4);
        assert_eq!(reader.room.take_skipped(), 4);
        assert_eq!((reader.room.skipped(), reader.room.len()), (0, 1));
        reader.room.skip(u64::MAX - 1);
        reader.room.skip(5);
        let _ = reader.offer("a", 6);
        assert_eq!(reader.room.take_skipped(), u64::MAX);
    }

    /// An event that counts when it is dropped.
    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    #[test]
    fn an_event_is_dropped_once_and_by_the_caller() {
        let by_key = Delivery::latest_by_key(2, |_: &Counted| ()).into_mode();
        for mode in [Mode::Latest, by_key] {
            let drops = Arc::new(AtomicUsize::new(0));
            let keys = mode.keys();
            let mut rooms: [Room<AnyEvent>; 2] = [mode.room(), mode.room()];
            let mut older = Vec::new();
            for sent in 0..10 {
                let event: AnyEvent = Arc::new(Counted(drops.clone()));
                let key = keys.as_ref().and_then(|keys| keys.of(&event));
                for room in &mut rooms {
                    match room.offer(&event, key.as_ref()) {
                        Accepted => assert_eq!(sent, 0),
                        Replaced(event) => older.push(event),
                        Passed | Overflow => panic!("it has room"),
                    }
                }
                drop(event);
                // Nothing is dropped in the room, which a topic has locked.
                assert_eq!(drops.load(Relaxed), usize::saturating_sub(sent, 1));
                older.clear();
                assert_eq!(drops.load(Relaxed), sent);
            }
            let [mut one, other] = rooms;
            drop(one.take());
            assert_eq!(drops.load(Relaxed), 9);
            drop((one, other));
            assert_eq!(drops.load(Relaxed), 10);
        }
    }

    fn memory(room: &Room<AnyEvent>) -> [usize; 2] {
        match &room.waiting {
            Waiting::ByKey(line) => [line.queue.capacity(), line.places.capacity()],
            Waiting::Elsewhere | Waiting::One(_) => panic!("it has no memory of its own"),
        }
    }

    #[test]
    fn memory_follows_use() {
        let mut reader = Reader::new(&by_article(5_000));
        assert_eq!(memory(&reader.room), [0, 0]);
        for cents in 0..5_000 {
            assert_eq!(reader.offer(&cents.to_string(), cents), Accepted);
        }
        assert!(memory(&reader.room).iter().all(|room| *room >= 5_000));
        for cents in 0..4_990 {
            assert_eq!(reader.take(), Some(cents));
        }
        // Also if some are always left.
        assert!(memory(&reader.room).iter().all(|room| *room < 100));
        assert_eq!(reader.take_all(), (4_990..5_000).collect::<Vec<_>>());
        let empty = memory(&reader.room);
        assert!(empty[0] >= 16 && empty[0] < 50 && empty[1] < 50);
        // Few events at once take no new memory, nor give any back.
        for cents in 0..200 {
            for article in 0..10 {
                assert_eq!(reader.offer(&article.to_string(), cents), Accepted);
            }
            assert_eq!(reader.take_all(), [cents; 10]);
            assert_eq!(memory(&reader.room), empty);
        }
    }

    #[test]
    fn a_room_that_needs_none_has_no_memory() {
        assert!(size_of::<Room<AnyEvent>>() <= 32);
        assert!(size_of::<Distinct<Said>>() <= 24);
    }

    #[test]
    fn a_key_is_asked_for_once_for_each_event() {
        let asked = Arc::new(AtomicUsize::new(0));
        let counts = asked.clone();
        let mode = Delivery::latest_by_key(9, move |price: &Price| {
            counts.fetch_add(1, Relaxed);
            price.article.clone()
        });
        let keys = mode.into_mode().keys().unwrap();
        let [a, b, again] = [price("a", 1), price("b", 1), price("a", 2)].map(|it| keys.of(&it));
        assert_eq!(a, again);
        assert_ne!(a, b);
        assert_eq!(asked.load(Relaxed), 3);
        assert_eq!(keys.of(&(Arc::new(1_u8) as AnyEvent)), None);
        assert_eq!(asked.load(Relaxed), 3);
    }

    #[test]
    fn the_topics_of_a_hub_have_keys_of_their_own() {
        let mode = by_article(1);
        let [one, other] = [mode.keys().unwrap(), mode.keys().unwrap()];
        let first = one.of(&price("a", 1));
        assert_eq!(first.map(|key| *key.0), Some(1));
        assert_eq!(other.of(&price("b", 1)).map(|key| *key.0), Some(1));
        assert_eq!(locked(&one.table).keys.len(), 1);
    }

    #[test]
    fn keys_that_nobody_has_are_let_go_of() {
        let keys = by_article(1).keys().unwrap();
        let held = keys.of(&price("held", 0));
        for cents in 0..10_000 {
            assert!(keys.of(&price(&cents.to_string(), cents)).is_some());
            assert!(locked(&keys.table).keys.len() <= 1 + 65);
        }
        assert_eq!(keys.of(&price("held", 1)), held);
        let many: Vec<_> = (0..1_000)
            .map(|cents| keys.of(&price(&cents.to_string(), cents)))
            .collect();
        for (cents, key) in many.iter().enumerate() {
            assert_eq!(keys.of(&price(&cents.to_string(), 0)), *key);
        }
        drop(many);
        keys.release();
        assert_eq!(locked(&keys.table).keys.len(), 1);
        assert!(locked(&keys.table).keys.capacity() < 10);
        assert_eq!(keys.of(&price("held", 2)), held);
        drop(held);
        keys.release();
        assert_eq!(locked(&keys.table).keys.len(), 0);
    }

    /// Obviously right, and slow.
    struct Model {
        waiting: Vec<(u32, u32)>,
        max: usize,
        skipped: u64,
    }

    impl Model {
        fn offer(&mut self, key: u32, event: u32) -> Offered<u32> {
            for (known, waits) in &mut self.waiting {
                if *known == key {
                    self.skipped += 1;
                    return Replaced(replace(waits, event));
                }
            }
            if self.waiting.len() == self.max {
                self.skipped += 1;
                return Overflow;
            }
            self.waiting.push((key, event));
            Accepted
        }

        fn take(&mut self) -> Option<u32> {
            (!self.waiting.is_empty()).then(|| self.waiting.remove(0).1)
        }
    }

    /// Numbers that look random and are the same each time.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, end: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 32) as u32 % end
        }
    }

    #[test]
    fn a_room_does_as_its_model() {
        let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
        for (max, keys) in [(1, 1), (1, 3), (3, 3), (4, 6), (20, 50), (100, 90)] {
            let mut reader = Reader::new(&by_article(max));
            let mut model = Model {
                waiting: Vec::new(),
                max,
                skipped: 0,
            };
            let mut overflows = 0;
            for event in 0..5_000 {
                // It fills up for a while, and is then emptied.
                let offers = if event / 250 % 2 == 0 { 7 } else { 3 };
                if numbers.below(10) < offers {
                    let key = numbers.below(keys);
                    let expected = model.offer(key, event);
                    overflows += usize::from(expected == Overflow);
                    assert_eq!(reader.offer(&key.to_string(), event), expected);
                } else {
                    assert_eq!(reader.take(), model.take());
                }
                assert_eq!(reader.room.len(), model.waiting.len());
                assert_eq!(reader.room.skipped(), model.skipped);
            }
            assert_eq!(overflows > 0, keys as usize > max, "{max} of {keys}");
        }
    }

    struct Said {
        text: &'static str,
        is_error: bool,
    }

    impl Answer for Said {
        fn has_errors(&self) -> bool {
            self.is_error
        }

        fn is_same(&self, other: &Self) -> bool {
            self.text == other.text
        }
    }

    fn said(text: &'static str) -> Arc<Said> {
        let is_error = text.starts_with('!');
        Arc::new(Said { text, is_error })
    }

    #[test]
    fn the_same_answer_is_not_sent_again() {
        let mut distinct = Mode::Latest.distinct();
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
    }

    #[test]
    fn answers_are_compared_with_those_of_their_key() {
        let mode = by_article(2);
        let keys = mode.keys().unwrap();
        let mut distinct = mode.distinct();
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
            let key = keys.of(&price(article, 0));
            let changed = distinct.changed(key.as_ref(), &said(text));
            assert_eq!(changed, is_sent, "{article} {text}");
        }
    }

    #[test]
    fn answers_are_kept_for_as_many_keys_as_may_wait() {
        let mode = by_article(3);
        let keys = mode.keys().unwrap();
        let mut distinct = mode.distinct();
        let mut changed = |article: &str, text| {
            let key = keys.of(&price(article, 0));
            let changed = distinct.changed(key.as_ref(), &said(text));
            let by_key = distinct.by_key.as_ref().unwrap();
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
        // The topic keeps no keys for longer than they are of use.
        keys.release();
        assert_eq!(locked(&keys.table).keys.len(), 3);
    }

    #[test]
    fn a_mode_says_what_it_is() {
        assert_eq!(format!("{:?}", Delivery::<u8>::Every), "Every");
        assert_eq!(format!("{:?}", Delivery::<u8>::Latest), "Latest");
        let by_key = Delivery::latest_by_key(7, |event: &u8| *event);
        assert_eq!(format!("{by_key:?}"), "LatestByKey { max_keys: 7, .. }");
    }

    /// A hub is used from many threads.
    #[test]
    fn all_of_it_goes_to_other_threads() {
        fn check<T: Send + Sync>() {}
        check::<Delivery<std::cell::Cell<u8>>>();
        check::<(Mode, Keys, Room<AnyEvent>, Distinct<Said>)>();
    }
}
