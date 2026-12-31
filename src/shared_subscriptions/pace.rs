// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a hub does to its events before anyone gets them.
//!
//! Nothing in here waits, reads a clock, locks or depends on the type of the events. Whoever
//! has the topic calls it while the topic is locked, and says what time it is.
//!
//! What a method gives back is to be dropped once the topic is not locked any more: an event
//! and a key may be code of the application that uses the topic. For the same reason
//! [`KeyOf::of`] is called before it is locked.
//!
//! # Pacing
//!
//! With a [`Pace`], a topic sends at most one event for each key in an interval. The first one
//! goes out at once. Of those that come within the interval after it, the newest goes out when
//! the interval is over, and then the next one starts.
//!
//! ## Time
//!
//! A time is how long the topic has been there: `started.elapsed()` of an
//! [`Instant`](std::time::Instant) that is kept beside the [`Pace`]. A
//! [`Timer`](crate::runtime::Timer) only waits for a while. To wait until `next` is
//! `timer.delay(next.saturating_sub(started.elapsed()))`. If it is over too early or too late,
//! nothing goes wrong: [`Pace::due`] looks at the time that it is given.
//!
//! ## Who calls what
//!
//! To send an event is, with the topic locked throughout:
//!
//! 1. [`Pace::due`], and all that it gives goes to the subscribers. So what is due goes out
//!    even if the task below is late or gone, and before the new event.
//! 2. [`Pace::offer`]. [`Offered::Send`] goes to the subscribers too. After an
//!    [`Offered::Held`] with a time in `wake`, the task is started, or woken if there is one.
//!
//! There is one task for a topic, and only while an event is held:
//!
//! ```text
//! async fn drive(topic: Weak<Topic>, timer: Arc<dyn Timer>) {
//!     // Its `Drop` takes back the mark that there is a task, whatever ends it.
//!     let _running = Running(topic.clone());
//!     loop {
//!         let Some(it) = topic.upgrade() else { return };
//!         let mut state = it.state();
//!         let due = state.pace.due(it.now());
//!         state.send_all(&due.events); // no `await` between these two
//!         let Some(next) = due.next else {
//!             state.has_task = false; // while it is locked, so that no event is missed
//!             return;
//!         };
//!         drop(state);
//!         drop(due);
//!         let mut delay = timer.delay(next.saturating_sub(it.now()));
//!         drop(it); // the task does not keep the topic
//!         poll_fn(|cx| {
//!             let Some(it) = topic.upgrade() else { return Poll::Ready(()) };
//!             let mut state = it.state();
//!             state.task_waker = Some(cx.waker().clone());
//!             // An event was held that is due before the one that this waits for.
//!             let is_early = state.pace.next().is_some_and(|earliest| earliest < next);
//!             drop(state);
//!             match is_early {
//!                 true => Poll::Ready(()),
//!                 false => delay.as_mut().poll(cx),
//!             }
//!         })
//!         .await;
//!     }
//! }
//! ```
//!
//! ## If the task is dropped
//!
//! All that is held is in the [`Pace`], and none of it in the task. So a task that is dropped
//! between [`Pace::offer`] and [`Pace::due`] loses nothing, and the next call of
//! [`Pace::due`] gives what became due meanwhile. This has to be true for it:
//!
//! - What [`Pace::due`] gives is sent before the topic is unlocked, without an `await`.
//! - The topic knows that it has no task any more, or it never starts another one. Then what
//!   is held waits until the next event is sent.
//! - If a task cannot be started, there is nobody to wait for. Then [`Pace::flush`] gives
//!   what is held, to be sent at once.
//!
//! When the hub is dropped, [`Pace::flush`] gives the last events before the topic is closed.
//!
//! ## Without subscribers
//!
//! An event that is held must not go out after one that is newer. So either each event goes
//! through the [`Pace`], also while there are no subscribers, or the last one that leaves
//! takes what is held with it, by [`Pace::flush`].
//!
//! # The latest events
//!
//! [`LatestEvents`] has the newest event of each key, for those who subscribe later. It takes
//! what goes out of the [`Pace`], and not what goes in: else a new subscriber would get an
//! event that is still held, and get it again when it is due.
//!
//! ## Who subscribes while an event is sent
//!
//! It gets the latest event of a key and then the next one, with none lost and none twice.
//! The numbers of the events in the topic are what tells: a subscriber has the number of the
//! first event that it takes from there. This is what makes it so:
//!
//! 1. The sender calls [`LatestEvents::record`] with the number of the event, and puts the
//!    event into the topic after that.
//! 2. The subscriber gets its number, and calls [`LatestEvents::before`] with it after that.
//!
//! An event with a lower number than the subscriber's was recorded before it was put there,
//! so it is among the latest ones, or a newer one of its key is. One with that number or a
//! higher one comes from the topic, and [`LatestEvents::before`] leaves it out. If both do
//! this while the topic is locked, as they should, there is nothing between the steps. The
//! number still has to go up without subscribers, when the topic keeps no event.
//!
//! # What a subscriber was not sent
//!
//! [`Skipped`] counts it, and [`Skipped::entry`] is what a response says of it in its
//! `extensions`.
//!
//! The answer of a group is one text, but each message has a copy of it already: a message is
//! one piece of memory, and has the `id` that its client chose before the answer. With an
//! entry in the `extensions`, the answer is still copied once. What comes on top for that
//! message is the entry in the map, its text of about 50 bytes, and two short pieces of memory
//! for what is before and after the answer. A message without a notice has nothing on top.
//!
//! Nothing cheaper would do. The protocols have no message for this, and a client may close
//! the connection for one that it does not know. If a transport sends an answer in several
//! pieces some day, the entry is in the last piece, and the answer needs no copy with it or
//! without it.

// Without `resolvers` there is no hub.
#![cfg(feature = "resolvers")]
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the hub does not use all of it yet")
)]

use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    hash::{Hash, Hasher},
    mem::{replace, take},
    sync::Arc,
    time::Duration,
};

use graphql_turbo_value::json;

use super::AnyEvent;
use crate::{JsonWriter, Value, hash::HashMap};

/// A value of the application that is the key of an event.
trait KeyValue: Any + Send + Sync {
    fn is_same(&self, other: &dyn KeyValue) -> bool;
    fn hash_to(&self, state: &mut dyn Hasher);
}

impl<K: Eq + Hash + Any + Send + Sync> KeyValue for K {
    fn is_same(&self, other: &dyn KeyValue) -> bool {
        let other: &dyn Any = other;
        other.downcast_ref::<K>() == Some(self)
    }

    fn hash_to(&self, mut state: &mut dyn Hasher) {
        self.hash(&mut state);
    }
}

/// What the events have in common of which a newer one replaces an older one. A copy is the
/// same key, and costs next to nothing.
#[derive(Clone)]
pub(crate) struct ConflationKey(Option<Arc<dyn KeyValue>>);

impl ConflationKey {
    /// The key of all events of a topic without a function for it.
    pub(crate) const WHOLE_TOPIC: Self = Self(None);

    pub(crate) fn new<K: Eq + Hash + Send + Sync + 'static>(key: K) -> Self {
        Self(Some(Arc::new(key)))
    }
}

impl PartialEq for ConflationKey {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(key), Some(other)) => key.is_same(&**other),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }
}

impl Eq for ConflationKey {}

impl Hash for ConflationKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            Some(key) => key.hash_to(state),
            None => state.write_u8(0),
        }
    }
}

type KeyFn = dyn Fn(&(dyn Any + Send + Sync)) -> ConflationKey + Send + Sync;

/// Gives the key of an event. A hub has one of these for all that goes by keys, and calls it
/// once for an event.
#[derive(Clone)]
pub(crate) struct KeyOf(Option<Arc<KeyFn>>);

impl KeyOf {
    /// All events have the same key.
    pub(crate) const WHOLE_TOPIC: Self = Self(None);

    /// The events are of the type `T`.
    pub(crate) fn new<T, K>(key: impl Fn(&T) -> K + Send + Sync + 'static) -> Self
    where
        T: Send + Sync + 'static,
        K: Eq + Hash + Send + Sync + 'static,
    {
        Self(Some(Arc::new(move |event| {
            // It always has this type, as the hub has only events of it.
            let event = event.downcast_ref::<T>();
            event.map_or(ConflationKey::WHOLE_TOPIC, |event| {
                ConflationKey::new(key(event))
            })
        })))
    }

    /// Calls code of the application, so nothing is to be locked.
    pub(crate) fn of(&self, event: &AnyEvent) -> ConflationKey {
        let key = self.0.as_ref();
        key.map_or(ConflationKey::WHOLE_TOPIC, |key| key(&**event))
    }
}

/// What became of an event that [`Pace::offer`] was given.
#[must_use]
pub(crate) enum Offered {
    /// It goes out now.
    Send(AnyEvent),
    /// It goes out when the interval of its key is over, unless a newer one replaces it.
    Held {
        /// When that is, if it is before all that was held already. Then what waits for
        /// [`Pace::next`] has to be told.
        wake: Option<Duration>,
    },
    /// The same, and this is the older event that it replaced. No time changed.
    Replaced(AnyEvent),
    /// There are as many keys as there may be, and this is not one of them. The event is
    /// given back, for the caller to send it unpaced or to refuse it.
    Overflow(AnyEvent),
}

/// An event that was held, and goes out.
pub(crate) struct Paced {
    pub(crate) key: ConflationKey,
    pub(crate) event: AnyEvent,
    /// How many events it replaced since the last one of its key went out. This is for all
    /// subscribers: one that came meanwhile was not there for some of them.
    pub(crate) replaced: u64,
}

/// What [`Pace::due`] gives.
#[derive(Default)]
#[must_use]
pub(crate) struct Due {
    /// To be sent in this order.
    pub(crate) events: Vec<Paced>,
    /// When to ask again. `None` if nothing is held.
    pub(crate) next: Option<Duration>,
    /// Keys that nobody else may have. They are here only to be dropped later.
    forgotten: Vec<ConflationKey>,
}

/// A key of which an event went out.
struct Turn {
    key: ConflationKey,
    /// When the next one may.
    at: Duration,
}

struct Held {
    event: AnyEvent,
    replaced: u64,
}

/// Lets out at most one event for each key in an interval, see the [module](self).
///
/// A key takes memory from when an event of it goes out until its interval is over with
/// nothing held: about 80 bytes and the key itself, and about 50 more with the event that is
/// held. There are never more than `max_keys`, and no memory is reserved for them.
///
/// To offer an event takes the same time with any number of keys, but for finding a place
/// among the events that are held, which is logarithmic. So is each event that is due.
pub(crate) struct Pace {
    interval: Duration,
    max_keys: usize,
    /// The latest time that it was told.
    now: Duration,
    /// The numbers of the turns. Each key has one turn.
    turns: HashMap<ConflationKey, u64>,
    /// The number of the first turn in the queue.
    first: u64,
    /// In the order of their times, as all of them have the same interval, and time only
    /// goes up. So the order of the numbers is that of the times.
    queue: VecDeque<Turn>,
    /// By the numbers of the turns.
    held: BTreeMap<u64, Held>,
}

impl Pace {
    /// At most one event for each key in an `interval`. An interval of 0 holds nothing.
    ///
    /// `max_keys` is how many keys there may be that are within their interval. 0 is 1. The
    /// keys come from the events, so this bounds what a source of events can take up.
    pub(crate) fn new(interval: Duration, max_keys: usize) -> Self {
        Self {
            interval,
            max_keys: max_keys.max(1),
            now: Duration::ZERO,
            turns: HashMap::default(),
            first: 0,
            queue: VecDeque::new(),
            held: BTreeMap::new(),
        }
    }

    /// Takes an event that is sent at this time.
    ///
    /// What is due goes first, so [`Pace::due`] is to be called before this. If it is not,
    /// a key whose interval is over may have to wait for it: its event is held behind those
    /// that are due before it.
    pub(crate) fn offer(&mut self, now: Duration, key: &ConflationKey, event: AnyEvent) -> Offered {
        let now = self.advance(now);
        while self.is_first_over(now) && !self.held.contains_key(&self.first) {
            self.forget_first();
        }
        if let Some(turn) = self.turns.get(key).copied() {
            if let Some(held) = self.held.get_mut(&turn) {
                held.replaced = held.replaced.saturating_add(1);
                return Offered::Replaced(replace(&mut held.event, event));
            }
            self.held.insert(turn, Held { event, replaced: 0 });
            let is_earliest = self.earliest() == Some(turn);
            let wake = self.next().filter(|_| is_earliest);
            return Offered::Held { wake };
        }
        if self.turns.len() >= self.max_keys {
            return Offered::Overflow(event);
        }
        // First what may call code of the application, which could panic.
        let turn = self.end();
        self.turns.insert(key.clone(), turn);
        self.queue.push_back(Turn {
            key: key.clone(),
            at: now.saturating_add(self.interval),
        });
        Offered::Send(event)
    }

    /// Takes out what is to be sent at this time, and says when there is more.
    ///
    /// The events are in the order in which their keys became due. Keys that became due at
    /// the same time are in the order in which they had their last events, which is that of
    /// their first ones. The next interval of each key starts now. So a key with many
    /// events goes behind the others each time, and none of them waits for longer than its
    /// interval.
    pub(crate) fn due(&mut self, now: Duration) -> Due {
        let now = self.advance(now);
        let mut due = Due::default();
        // Each turn once, also if the interval is 0.
        for _ in 0..self.queue.len() {
            if !self.is_first_over(now) {
                break;
            }
            if !self.held.contains_key(&self.first) {
                due.forgotten.extend(self.forget_first());
                continue;
            }
            let end = self.end();
            // First what may call code of the application, which could panic.
            if let Some(first) = self.queue.front()
                && let Some(turn) = self.turns.get_mut(&first.key)
            {
                *turn = end;
            }
            if let (Some(turn), Some(held)) =
                (self.queue.pop_front(), self.held.remove(&self.first))
            {
                self.queue.push_back(Turn {
                    key: turn.key.clone(),
                    at: now.saturating_add(self.interval),
                });
                due.events.push(Paced {
                    key: turn.key,
                    event: held.event,
                    replaced: held.replaced,
                });
            }
            self.first += 1;
        }
        self.give_back();
        due.next = self.next();
        due
    }

    /// Takes out all that is held, in the order in which it would be due, and forgets all
    /// keys. This is for when nobody can wait: the hub is closed, or has no task.
    pub(crate) fn flush(&mut self) -> Due {
        let mut due = Due::default();
        self.turns = HashMap::default();
        let mut held = take(&mut self.held);
        for turn in take(&mut self.queue) {
            match held.remove(&self.first) {
                Some(Held { event, replaced }) => due.events.push(Paced {
                    key: turn.key,
                    event,
                    replaced,
                }),
                None => due.forgotten.push(turn.key),
            }
            self.first += 1;
        }
        due
    }

    /// When the first event that is held becomes due.
    pub(crate) fn next(&self) -> Option<Duration> {
        let at = self.earliest()?.saturating_sub(self.first);
        // There are not more turns than `max_keys`, which is a `usize`.
        self.queue.get(at as usize).map(|turn| turn.at)
    }

    /// How many keys there are.
    pub(crate) fn len(&self) -> usize {
        self.queue.len()
    }

    /// The first turn for which an event is held.
    fn earliest(&self) -> Option<u64> {
        self.held.first_key_value().map(|(turn, _)| *turn)
    }

    /// The number of the next turn.
    fn end(&self) -> u64 {
        self.first + self.queue.len() as u64
    }

    /// Two threads may read the clock in one order, and get here in the other.
    fn advance(&mut self, now: Duration) -> Duration {
        self.now = self.now.max(now);
        self.now
    }

    fn is_first_over(&self, now: Duration) -> bool {
        self.queue.front().is_some_and(|turn| turn.at <= now)
    }

    /// Only for a turn without an event.
    fn forget_first(&mut self) -> Option<ConflationKey> {
        // The key stays in both or in none if its code panics.
        self.turns.remove(&self.queue.front()?.key);
        self.first += 1;
        self.queue.pop_front().map(|turn| turn.key)
    }

    /// Lets go of memory that many keys took once.
    fn give_back(&mut self) {
        let len = self.queue.len();
        if self.queue.capacity() > 64 && len < self.queue.capacity() / 4 {
            self.queue.shrink_to(len * 2);
            self.turns.shrink_to(len * 2);
        }
    }
}

/// The newest event of a key.
#[derive(Clone)]
pub(crate) struct Latest {
    pub(crate) key: ConflationKey,
    pub(crate) event: AnyEvent,
    /// That of the event in its topic.
    pub(crate) number: u64,
}

/// The newest event of each key, for those who subscribe later. See the [module](self).
///
/// At `max_keys`, the key that had no event for the longest time is forgotten for a new one.
/// That differs from a [`Pace`], which refuses the new key. What a [`Pace`] holds was sent to
/// nobody yet, and forgetting it would lose an event, or the interval of its key. What is
/// forgotten here has gone out: a new subscriber does not see that key until its next event,
/// and nobody else loses anything.
///
/// It keeps one event for each key, with about 90 bytes and the key itself. No memory is
/// reserved.
pub(crate) struct LatestEvents {
    max_keys: usize,
    /// By their numbers. So the first one is that of the key to forget.
    by_number: BTreeMap<u64, Latest>,
    numbers: HashMap<ConflationKey, u64>,
}

impl LatestEvents {
    /// Keeps the events of up to `max_keys` keys. 0 is 1.
    pub(crate) fn new(max_keys: usize) -> Self {
        Self {
            max_keys: max_keys.max(1),
            by_number: BTreeMap::new(),
            numbers: HashMap::default(),
        }
    }

    /// Takes an event that goes out with this number, before it is put into the topic.
    ///
    /// Gives back what is not kept any more. That is the event itself if there is a newer
    /// one of its key.
    pub(crate) fn record(
        &mut self,
        number: u64,
        key: &ConflationKey,
        event: AnyEvent,
    ) -> Option<Latest> {
        let latest = Latest {
            key: key.clone(),
            event,
            number,
        };
        let last = self.numbers.get(key).copied();
        if last.is_some_and(|last| last >= number) || self.by_number.contains_key(&number) {
            return Some(latest);
        }
        self.numbers.insert(key.clone(), number);
        self.by_number.insert(number, latest);
        if let Some(last) = last {
            return self.by_number.remove(&last);
        }
        if self.by_number.len() <= self.max_keys {
            return None;
        }
        let (_, oldest) = self.by_number.pop_first()?;
        self.numbers.remove(&oldest.key);
        Some(oldest)
    }

    /// The newest event of a key.
    pub(crate) fn latest(&self, key: &ConflationKey) -> Option<&Latest> {
        self.by_number.get(self.numbers.get(key)?)
    }

    /// The newest events of all keys, in the order in which they went out.
    pub(crate) fn latest_all(&self) -> impl Iterator<Item = &Latest> {
        self.by_number.values()
    }

    /// What a new subscriber gets first, in the order in which it went out. `next` is the
    /// number of the first event that it takes from the topic, and is to be known before
    /// this is called.
    pub(crate) fn before(&self, next: u64) -> Vec<Latest> {
        let events = self.by_number.range(..next);
        events.map(|(_, latest)| latest.clone()).collect()
    }
}

/// Why a subscriber was not sent an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum SkipCause {
    /// It was so far behind that the event was no longer kept.
    Lagged,
    /// A newer event of the same key came before it took this one.
    Conflated,
    /// The hub sent a newer event of the same key instead, as the interval was not over.
    Paced,
}

impl SkipCause {
    /// The name that clients get.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Lagged => "LAGGED",
            Self::Conflated => "CONFLATED",
            Self::Paced => "PACED",
        }
    }
}

/// How many events a subscriber was not sent for one cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct SkippedEvents {
    /// It stays at the largest number once it gets there.
    pub(crate) count: u64,
    pub(crate) cause: SkipCause,
}

/// What a subscriber was not sent since its last response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Skipped {
    lagged: u64,
    conflated: u64,
    paced: u64,
}

impl Skipped {
    /// The name of the entry in the `extensions`.
    pub(crate) const KEY: &'static str = "skippedEvents";

    /// Counts more of them.
    pub(crate) fn add(&mut self, cause: SkipCause, count: u64) {
        let counted = match cause {
            SkipCause::Lagged => &mut self.lagged,
            SkipCause::Conflated => &mut self.conflated,
            SkipCause::Paced => &mut self.paced,
        };
        *counted = counted.saturating_add(count);
    }

    /// Each cause that there was, in the order of [`SkipCause`].
    pub(crate) fn events(&self) -> impl Iterator<Item = SkippedEvents> {
        let all = [
            (SkipCause::Lagged, self.lagged),
            (SkipCause::Conflated, self.conflated),
            (SkipCause::Paced, self.paced),
        ];
        let all = all.into_iter().filter(|(_, count)| *count > 0);
        all.map(|(cause, count)| SkippedEvents { count, cause })
    }

    /// What [`Response::extension`](crate::Response::extension) takes to tell the client.
    /// `None` if nothing was skipped.
    ///
    /// The value is JSON text already, with an object for each cause that there was:
    ///
    /// ```json
    /// {"skippedEvents":[{"count":3,"cause":"LAGGED"},{"count":12,"cause":"PACED"}]}
    /// ```
    pub(crate) fn entry(&self) -> Option<(&'static str, Value)> {
        self.events().next()?;
        let mut out = JsonWriter::with_capacity(64);
        json::write_list(out.text_mut(), self.events(), |out, skipped| {
            out.extend_from_slice(b"{\"count\":");
            json::write_uint(out, skipped.count);
            out.extend_from_slice(b",\"cause\":");
            json::write_str(out, skipped.cause.as_str());
            out.push(b'}');
        });
        Some((Self::KEY, out.finish()))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    const INTERVAL: u64 = 100;

    const fn ms(time: u64) -> Duration {
        Duration::from_millis(time)
    }

    fn to_ms(time: Duration) -> u64 {
        time.as_millis() as u64
    }

    fn event(id: u32) -> AnyEvent {
        Arc::new(id)
    }

    fn id_of(event: &AnyEvent) -> u32 {
        *event.downcast_ref().unwrap()
    }

    /// The events 100 to 199 have the key 1, and so on.
    fn key_of(event: &AnyEvent) -> ConflationKey {
        KeyOf::new(|id: &u32| id / 100).of(event)
    }

    #[derive(Debug, PartialEq)]
    enum Got {
        Sent(u32),
        /// Until when, if the task is to be told.
        Held(Option<u64>),
        Replaced(u32),
        Overflow(u32),
    }

    fn offer(pace: &mut Pace, now: u64, id: u32) -> Got {
        let event = event(id);
        match pace.offer(ms(now), &key_of(&event), event) {
            Offered::Send(event) => Got::Sent(id_of(&event)),
            Offered::Held { wake } => Got::Held(wake.map(to_ms)),
            Offered::Replaced(event) => Got::Replaced(id_of(&event)),
            Offered::Overflow(event) => Got::Overflow(id_of(&event)),
        }
    }

    /// The events with how many they replaced, and the next time.
    type DueIds = (Vec<(u32, u64)>, Option<u64>);

    fn ids(due: &Due) -> DueIds {
        let events = due.events.iter();
        let events = events.map(|paced| {
            assert!(paced.key == key_of(&paced.event));
            (id_of(&paced.event), paced.replaced)
        });
        (events.collect(), due.next.map(to_ms))
    }

    fn due(pace: &mut Pace, now: u64) -> DueIds {
        ids(&pace.due(ms(now)))
    }

    fn next(pace: &Pace) -> Option<u64> {
        pace.next().map(to_ms)
    }

    fn pace(max_keys: usize) -> Pace {
        Pace::new(ms(INTERVAL), max_keys)
    }

    #[test]
    fn keys_are_the_same_by_value_and_type() {
        let key = ConflationKey::new;
        assert!(key(1_u32) == ConflationKey::new(1_u32));
        assert!(key(1_u32) != ConflationKey::new(2_u32));
        assert!(key(1_u32) != ConflationKey::new(1_i32));
        assert!(key(1_u32) != ConflationKey::WHOLE_TOPIC);
        assert!(KeyOf::WHOLE_TOPIC.of(&event(1)) == ConflationKey::WHOLE_TOPIC);
        assert!(KeyOf::WHOLE_TOPIC.of(&event(1)) == KeyOf::WHOLE_TOPIC.of(&event(2)));
        // An event of another type, which a hub never has.
        let other: AnyEvent = Arc::new("text");
        assert!(key_of(&other) == ConflationKey::WHOLE_TOPIC);
    }

    #[test]
    fn a_lone_event_goes_out_at_once_and_leaves_nothing() {
        let mut pace = pace(8);
        assert_eq!(offer(&mut pace, 5, 100), Got::Sent(100));
        assert_eq!((next(&pace), pace.len()), (None, 1));
        assert_eq!(due(&mut pace, 104), (vec![], None));
        assert_eq!(pace.len(), 1);
        assert_eq!(due(&mut pace, 105), (vec![], None));
        assert_eq!(pace.len(), 0);
    }

    #[test]
    fn the_interval_is_over_exactly_at_its_end() {
        for (after, expected) in [
            (INTERVAL - 1, Got::Held(Some(INTERVAL))),
            (INTERVAL, Got::Sent(101)),
            (INTERVAL + 1, Got::Sent(101)),
        ] {
            let mut pace = pace(8);
            assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
            assert_eq!(offer(&mut pace, after, 101), expected, "{after}");
        }
    }

    #[test]
    fn the_newest_event_that_is_held_goes_out_at_the_end() {
        for (at, expected) in [
            (INTERVAL - 1, (vec![], Some(INTERVAL))),
            (INTERVAL, (vec![(103, 2)], None)),
            (INTERVAL + 1, (vec![(103, 2)], None)),
        ] {
            let mut pace = pace(8);
            assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
            assert_eq!(offer(&mut pace, 1, 101), Got::Held(Some(INTERVAL)));
            assert_eq!(offer(&mut pace, 2, 102), Got::Replaced(101));
            assert_eq!(offer(&mut pace, 3, 103), Got::Replaced(102));
            assert_eq!(due(&mut pace, at), expected, "{at}");
        }
    }

    #[test]
    fn the_interval_starts_again_when_a_held_event_goes_out() {
        let mut pace = pace(8);
        assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
        assert_eq!(offer(&mut pace, 50, 101), Got::Held(Some(100)));
        // The timer is late.
        assert_eq!(due(&mut pace, 130), (vec![(101, 0)], None));
        assert_eq!(offer(&mut pace, 229, 102), Got::Held(Some(230)));
        assert_eq!(due(&mut pace, 229), (vec![], Some(230)));
        assert_eq!(due(&mut pace, 230), (vec![(102, 0)], None));
        assert_eq!(due(&mut pace, 330), (vec![], None));
        assert_eq!(pace.len(), 0);
    }

    #[test]
    fn keys_that_are_due_at_once_go_out_in_order() {
        let mut pace = pace(8);
        for id in [300, 100, 200] {
            assert_eq!(offer(&mut pace, 0, id), Got::Sent(id));
        }
        assert_eq!(offer(&mut pace, 10, 400), Got::Sent(400));
        // Held in another order than they are due.
        assert_eq!(offer(&mut pace, 20, 401), Got::Held(Some(110)));
        assert_eq!(offer(&mut pace, 20, 201), Got::Held(Some(100)));
        assert_eq!(offer(&mut pace, 20, 301), Got::Held(Some(100)));
        assert_eq!(offer(&mut pace, 20, 101), Got::Held(None));
        let all = vec![(301, 0), (101, 0), (201, 0), (401, 0)];
        assert_eq!(due(&mut pace, 500), (all, None));
        // They keep their order the next time.
        for id in [102, 402, 202, 302] {
            offer(&mut pace, 510, id);
        }
        let all = vec![(302, 0), (102, 0), (202, 0), (402, 0)];
        assert_eq!(due(&mut pace, 600), (all, None));
    }

    #[test]
    fn a_hot_key_does_not_hold_up_a_quiet_one() {
        let mut pace = pace(8);
        assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
        assert_eq!(offer(&mut pace, 1, 200), Got::Sent(200));
        assert_eq!(offer(&mut pace, 2, 201), Got::Held(Some(101)));
        assert_eq!(offer(&mut pace, 2, 101), Got::Held(Some(100)));
        for now in 3..100 {
            assert_eq!(offer(&mut pace, now, 101), Got::Replaced(101));
        }
        assert_eq!(due(&mut pace, 100), (vec![(101, 97)], Some(101)));
        assert_eq!(offer(&mut pace, 100, 102), Got::Held(None));
        assert_eq!(next(&pace), Some(101));
        assert_eq!(due(&mut pace, 101), (vec![(201, 0)], Some(200)));
    }

    #[test]
    fn the_earliest_time_is_right_after_each_step() {
        let mut pace = pace(8);
        assert_eq!(next(&pace), None);
        offer(&mut pace, 0, 100);
        offer(&mut pace, 10, 200);
        offer(&mut pace, 20, 300);
        assert_eq!(next(&pace), None);
        assert_eq!(offer(&mut pace, 30, 301), Got::Held(Some(120)));
        assert_eq!(next(&pace), Some(120));
        assert_eq!(offer(&mut pace, 31, 101), Got::Held(Some(100)));
        assert_eq!(next(&pace), Some(100));
        assert_eq!(offer(&mut pace, 32, 201), Got::Held(None));
        assert_eq!(next(&pace), Some(100));
        assert_eq!(offer(&mut pace, 33, 102), Got::Replaced(101));
        assert_eq!(next(&pace), Some(100));
        assert_eq!(due(&mut pace, 100), (vec![(102, 1)], Some(110)));
        assert_eq!(due(&mut pace, 110), (vec![(201, 0)], Some(120)));
        assert_eq!(due(&mut pace, 120), (vec![(301, 0)], None));
        assert_eq!(next(&pace), None);
    }

    #[test]
    fn a_new_key_beyond_the_cap_is_given_back() {
        let mut pace = pace(2);
        assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
        assert_eq!(offer(&mut pace, 1, 200), Got::Sent(200));
        assert_eq!(offer(&mut pace, 2, 300), Got::Overflow(300));
        // Those that are there go on.
        assert_eq!(offer(&mut pace, 3, 101), Got::Held(Some(100)));
        assert_eq!(offer(&mut pace, 3, 102), Got::Replaced(101));
        assert_eq!(offer(&mut pace, 99, 300), Got::Overflow(300));
        assert_eq!(due(&mut pace, 100), (vec![(102, 1)], None));
        assert_eq!(offer(&mut pace, 100, 300), Got::Overflow(300));
        // The key 2 is over, and makes room.
        assert_eq!(offer(&mut pace, 101, 300), Got::Sent(300));
        assert_eq!(offer(&mut pace, 101, 200), Got::Overflow(200));
        assert_eq!(pace.len(), 2);
    }

    #[test]
    fn a_cap_of_0_is_1() {
        let mut pace = pace(0);
        assert_eq!(offer(&mut pace, 0, 100), Got::Sent(100));
        assert_eq!(offer(&mut pace, 0, 200), Got::Overflow(200));
        assert_eq!(offer(&mut pace, 100, 200), Got::Sent(200));
    }

    #[test]
    fn an_event_waits_behind_what_is_due_before_it() {
        let mut pace = pace(8);
        offer(&mut pace, 0, 100);
        offer(&mut pace, 10, 200);
        offer(&mut pace, 20, 101);
        // Nobody asked what is due, and both intervals are over.
        assert_eq!(offer(&mut pace, 150, 102), Got::Replaced(101));
        assert_eq!(offer(&mut pace, 150, 201), Got::Held(None));
        assert_eq!(next(&pace), Some(100));
        assert_eq!(due(&mut pace, 150), (vec![(102, 1), (201, 0)], None));
    }

    #[test]
    fn time_does_not_go_back() {
        let mut pace = pace(8);
        assert_eq!(offer(&mut pace, 50, 100), Got::Sent(100));
        assert_eq!(offer(&mut pace, 40, 200), Got::Sent(200));
        assert_eq!(offer(&mut pace, 60, 201), Got::Held(Some(150)));
        assert_eq!(due(&mut pace, 150), (vec![(201, 0)], None));
        assert_eq!(due(&mut pace, 0), (vec![], None));
        assert_eq!(offer(&mut pace, 0, 202), Got::Held(Some(250)));
    }

    #[test]
    fn intervals_at_the_ends_of_their_range() {
        let mut none = Pace::new(Duration::ZERO, 1);
        for id in [100, 101, 200, 102] {
            assert_eq!(offer(&mut none, 7, id), Got::Sent(id));
            assert_eq!(due(&mut none, 7), (vec![], None));
        }
        let mut endless = Pace::new(Duration::MAX, 1);
        assert_eq!(offer(&mut endless, 7, 100), Got::Sent(100));
        let held = event(101);
        let held = endless.offer(ms(8), &key_of(&held), held);
        assert!(matches!(
            held,
            Offered::Held {
                wake: Some(Duration::MAX)
            }
        ));
        assert_eq!(endless.due(ms(u64::MAX)).events.len(), 0);
    }

    #[test]
    fn flush_gives_all_that_is_held_in_order() {
        let mut pace = pace(3);
        for id in [100, 200, 300] {
            offer(&mut pace, 0, id);
        }
        offer(&mut pace, 1, 301);
        offer(&mut pace, 2, 101);
        offer(&mut pace, 3, 102);
        assert_eq!(ids(&pace.flush()), (vec![(102, 1), (301, 0)], None));
        assert_eq!((next(&pace), pace.len()), (None, 0));
        assert_eq!(due(&mut pace, 500), (vec![], None));
        // It goes on as a new one.
        assert_eq!(offer(&mut pace, 500, 103), Got::Sent(103));
        assert_eq!(offer(&mut pace, 501, 104), Got::Held(Some(600)));
        assert_eq!(due(&mut pace, 600), (vec![(104, 0)], None));
    }

    #[test]
    fn memory_of_many_keys_is_given_back() {
        let mut pace = pace(10_000);
        for key in 1..=10_000 {
            assert_eq!(offer(&mut pace, 0, key * 100), Got::Sent(key * 100));
        }
        assert!(pace.queue.capacity() >= 10_000);
        assert_eq!(due(&mut pace, 100), (vec![], None));
        assert!(pace.queue.capacity() <= 64);
        assert!(pace.turns.capacity() <= 64);
    }

    /// Counts how often it is dropped.
    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn each_event_is_dropped_once_and_by_the_caller() {
        let counts: Vec<Arc<AtomicUsize>> = (0..5).map(|_| Arc::default()).collect();
        let dropped = || -> Vec<usize> {
            let counts = counts.iter();
            counts.map(|count| count.load(Ordering::Relaxed)).collect()
        };
        let key = &ConflationKey::WHOLE_TOPIC;
        let other = &ConflationKey::new(1);
        let mut pace = pace(1);
        let mut give =
            |now, key, at: usize| pace.offer(ms(now), key, Arc::new(Counted(counts[at].clone())));

        let sent = give(0, key, 0);
        let held = give(1, key, 1);
        assert!(matches!(held, Offered::Held { wake: Some(_) }));
        assert_eq!(dropped(), [0, 0, 0, 0, 0]);
        drop(sent);
        assert_eq!(dropped(), [1, 0, 0, 0, 0]);
        let replaced = give(2, key, 2);
        let refused = give(2, other, 3);
        assert!(matches!(replaced, Offered::Replaced(_)));
        assert!(matches!(refused, Offered::Overflow(_)));
        assert_eq!(dropped(), [1, 0, 0, 0, 0]);
        drop((replaced, refused));
        assert_eq!(dropped(), [1, 1, 0, 1, 0]);
        let due = pace.due(ms(100));
        assert_eq!((due.events.len(), dropped()), (1, vec![1, 1, 0, 1, 0]));
        drop(due);
        assert_eq!(dropped(), [1, 1, 1, 1, 0]);
        let last = pace.offer(ms(101), key, Arc::new(Counted(counts[4].clone())));
        assert!(matches!(last, Offered::Held { .. }));
        // What is still held goes with it.
        drop(pace);
        assert_eq!(dropped(), [1, 1, 1, 1, 1]);
    }

    /// A generator of numbers that are the same each time.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, end: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % end
        }
    }

    /// The same as a [`Pace`], with a look at all keys for each question.
    #[derive(Default)]
    struct Model {
        keys: BTreeMap<u32, ModelKey>,
        sent: u64,
    }

    struct ModelKey {
        /// The time of the last event, and how many had gone out before it.
        last: (u64, u64),
        held: Option<(u32, u64)>,
    }

    impl Model {
        fn send(&mut self, now: u64, key: u32) {
            self.sent += 1;
            let last = (now, self.sent);
            self.keys.insert(key, ModelKey { last, held: None });
        }

        fn next(&self) -> Option<u64> {
            let held = self.keys.values().filter(|key| key.held.is_some());
            held.map(|key| key.last.0 + INTERVAL).min()
        }

        fn due(&mut self, now: u64) -> DueIds {
            let keys = self.keys.iter();
            let over = keys.filter(|(_, it)| it.last.0 + INTERVAL <= now);
            let over: BTreeSet<_> = over.map(|(key, it)| (it.last, *key)).collect();
            let mut events = vec![];
            for (_, key) in over {
                if let Some(held) = self.keys.remove(&key).unwrap().held {
                    events.push(held);
                    self.send(now, key);
                }
            }
            (events, self.next())
        }

        fn offer(&mut self, now: u64, id: u32, max_keys: usize) -> Got {
            let before = self.next();
            let key = id / 100;
            if let Some(it) = self.keys.get_mut(&key) {
                if let Some((held, replaced)) = &mut it.held {
                    *replaced += 1;
                    return Got::Replaced(replace(held, id));
                }
                it.held = Some((id, 0));
                let (at, order) = it.last;
                let others = self.keys.iter().filter(|(other, _)| **other != key);
                let mut others = others.filter(|(_, it)| it.held.is_some());
                let is_first = others.all(|(_, it)| it.last > (at, order));
                assert!(is_first || before == self.next());
                return Got::Held(is_first.then_some(at + INTERVAL));
            }
            if self.keys.len() >= max_keys {
                return Got::Overflow(id);
            }
            self.send(now, key);
            Got::Sent(id)
        }
    }

    #[test]
    fn it_does_what_a_simple_model_does() {
        const MAX_KEYS: usize = 6;
        let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
        let (mut pace, mut model) = (pace(MAX_KEYS), Model::default());
        let mut last_sent = BTreeMap::<u32, u64>::new();
        // How many were sent, held, replaced and refused.
        let mut counts = [0_u64; 4];
        let (mut now, mut events) = (0, 0);
        for step in 0..6_000_u32 {
            now += match numbers.below(20) {
                0 => numbers.below(3 * INTERVAL),
                1..=9 => numbers.below(12),
                _ => 0,
            };
            let is_due = due(&mut pace, now);
            assert_eq!(is_due, model.due(now), "step {step}");
            let mut sent: Vec<u32> = is_due.0.iter().map(|(id, _)| *id).collect();
            if numbers.below(4) > 0 {
                // Half of them are of one key.
                let key = match numbers.below(2) {
                    0 => 1,
                    _ => 2 + numbers.below(9) as u32,
                };
                let id = key * 100 + step % 100;
                let got = offer(&mut pace, now, id);
                assert_eq!(got, model.offer(now, id, MAX_KEYS), "step {step}");
                events += 1;
                match got {
                    Got::Sent(id) => sent.push(id),
                    Got::Held(_) => counts[1] += 1,
                    Got::Replaced(_) => counts[2] += 1,
                    Got::Overflow(_) => counts[3] += 1,
                }
            }
            for id in sent {
                counts[0] += 1;
                let last = last_sent.insert(id / 100, now);
                assert!(
                    last.is_none_or(|last| now - last >= INTERVAL),
                    "step {step}"
                );
            }
            assert_eq!(next(&pace), model.next(), "step {step}");
            assert_eq!(pace.len(), model.keys.len(), "step {step}");
            assert!(pace.len() <= MAX_KEYS && pace.turns.len() == pace.len());
            // Each event went out, was replaced or refused, or is still held.
            let held = pace.held.len() as u64;
            assert_eq!(counts[0] + counts[2] + counts[3] + held, events);
        }
        assert!(counts.iter().all(|count| *count > 100), "{counts:?}");
    }

    fn record(latest: &mut LatestEvents, number: u64, id: u32) -> Option<u32> {
        let event = event(id);
        let dropped = latest.record(number, &key_of(&event), event)?;
        assert!(dropped.key == key_of(&dropped.event));
        Some(id_of(&dropped.event))
    }

    fn latest_ids<'a>(events: impl IntoIterator<Item = &'a Latest>) -> Vec<(u64, u32)> {
        let events = events.into_iter();
        events.map(|it| (it.number, id_of(&it.event))).collect()
    }

    fn latest_of(latest: &LatestEvents, id: u32) -> Option<u32> {
        let latest = latest.latest(&key_of(&event(id)))?;
        Some(id_of(&latest.event))
    }

    #[test]
    fn the_latest_event_of_a_key_is_kept() {
        let mut latest = LatestEvents::new(2);
        assert_eq!(latest_of(&latest, 100), None);
        assert_eq!(record(&mut latest, 0, 100), None);
        assert_eq!(record(&mut latest, 1, 200), None);
        assert_eq!(record(&mut latest, 2, 101), Some(100));
        assert_eq!(latest_of(&latest, 100), Some(101));
        assert_eq!(latest_of(&latest, 200), Some(200));
        assert_eq!(latest_of(&latest, 300), None);
        assert_eq!(latest_ids(latest.latest_all()), [(1, 200), (2, 101)]);
    }

    #[test]
    fn at_the_cap_the_key_without_an_event_for_longest_is_forgotten() {
        let mut latest = LatestEvents::new(3);
        for (number, id) in [(0, 100), (1, 200), (2, 300)] {
            assert_eq!(record(&mut latest, number, id), None);
        }
        assert_eq!(record(&mut latest, 3, 101), Some(100));
        assert_eq!(latest.latest_all().count(), 3);
        // Not the key 1, which was there first but had an event since.
        assert_eq!(record(&mut latest, 4, 400), Some(200));
        assert_eq!(latest_of(&latest, 200), None);
        assert_eq!(record(&mut latest, 5, 200), Some(300));
        let kept = [(3, 101), (4, 400), (5, 200)];
        assert_eq!(latest_ids(latest.latest_all()), kept);
        assert_eq!(latest.numbers.len(), 3);

        let mut one = LatestEvents::new(0);
        assert_eq!(record(&mut one, 0, 100), None);
        assert_eq!(record(&mut one, 1, 200), Some(100));
        assert_eq!(latest_ids(one.latest_all()), [(1, 200)]);
    }

    #[test]
    fn a_topic_without_keys_has_one_latest_event() {
        let key = &KeyOf::WHOLE_TOPIC.of(&event(0));
        let mut latest = LatestEvents::new(8);
        assert!(latest.record(0, key, event(100)).is_none());
        let dropped = latest.record(1, key, event(200)).unwrap();
        assert_eq!(id_of(&dropped.event), 100);
        assert_eq!(latest_ids(latest.latest_all()), [(1, 200)]);
    }

    #[test]
    fn an_older_event_does_not_replace_a_newer_one() {
        let mut latest = LatestEvents::new(8);
        assert_eq!(record(&mut latest, 5, 105), None);
        assert_eq!(record(&mut latest, 4, 104), Some(104));
        assert_eq!(record(&mut latest, 5, 106), Some(106));
        // No two events have one number.
        assert_eq!(record(&mut latest, 5, 200), Some(200));
        assert_eq!(record(&mut latest, 4, 201), None);
        assert_eq!(latest_ids(latest.latest_all()), [(4, 201), (5, 105)]);
        assert_eq!(latest.numbers.len(), 2);
    }

    #[test]
    fn who_subscribes_while_an_event_is_sent_gets_it_once() {
        #[derive(Clone, Copy)]
        enum Step {
            /// The sender, with the event 2.
            Record,
            Put,
            /// The subscriber.
            Number,
            Before,
        }
        use Step::{Before, Number, Put, Record};

        // All ways in which the two steps of each can come after one another, with what
        // comes from the latest events and what from the topic.
        type Numbered = Vec<(u64, u32)>;
        type Way = ([Step; 4], (Numbered, Numbered));
        let both = || (vec![(1, 200)], vec![(2, 101)]);
        let ways: [Way; 6] = [
            (
                [Record, Put, Number, Before],
                (vec![(1, 200), (2, 101)], vec![]),
            ),
            ([Record, Number, Put, Before], both()),
            ([Record, Number, Before, Put], both()),
            ([Number, Record, Put, Before], both()),
            ([Number, Record, Before, Put], both()),
            (
                [Number, Before, Record, Put],
                (vec![(0, 100), (1, 200)], vec![(2, 101)]),
            ),
        ];
        for (at, (steps, expected)) in ways.into_iter().enumerate() {
            let mut latest = LatestEvents::new(8);
            let mut topic = vec![];
            for (number, id) in [(0, 100), (1, 200)] {
                assert_eq!(record(&mut latest, number, id), None);
                topic.push((number, id));
            }
            let (mut next, mut first) = (0, vec![]);
            for step in steps {
                match step {
                    Record => assert_eq!(record(&mut latest, 2, 101), Some(100)),
                    Put => topic.push((2, 101)),
                    Number => next = topic.len(),
                    Before => first = latest_ids(&latest.before(next as u64)),
                }
            }
            assert_eq!((first, topic.split_off(next)), expected, "way {at}");
        }
    }

    fn text_of(skipped: &Skipped) -> Option<String> {
        let (key, value) = skipped.entry()?;
        assert_eq!(key, "skippedEvents");
        let mut out = vec![];
        value.write_json(&mut out);
        Some(String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_notice_says_how_many_and_why() {
        for (cause, name) in [
            (SkipCause::Lagged, "LAGGED"),
            (SkipCause::Conflated, "CONFLATED"),
            (SkipCause::Paced, "PACED"),
        ] {
            let mut skipped = Skipped::default();
            skipped.add(cause, 0);
            assert_eq!(text_of(&skipped), None);
            skipped.add(cause, 1);
            let one = format!(r#"[{{"count":1,"cause":"{name}"}}]"#);
            assert_eq!(text_of(&skipped), Some(one));
            let events: Vec<_> = skipped.events().collect();
            assert_eq!(events, [SkippedEvents { count: 1, cause }]);
            // It stays there.
            for count in [u64::MAX - 1, u64::MAX] {
                skipped.add(cause, count);
                let most = format!(r#"[{{"count":18446744073709551615,"cause":"{name}"}}]"#);
                assert_eq!(text_of(&skipped), Some(most));
            }
        }
    }

    #[test]
    fn a_notice_is_an_entry_of_the_extensions() {
        let mut skipped = Skipped::default();
        skipped.add(SkipCause::Paced, 12);
        skipped.add(SkipCause::Lagged, 1);
        skipped.add(SkipCause::Lagged, 2);
        let (key, value) = take(&mut skipped).entry().unwrap();
        assert_eq!(skipped, Skipped::default());
        assert!(skipped.entry().is_none());

        let response = crate::Response::new(5)
            .extension("limits", Value::from(1))
            .extension(key, value);
        let expected = concat!(
            r#"{"data":5,"extensions":{"limits":1,"skippedEvents":["#,
            r#"{"count":3,"cause":"LAGGED"},{"count":12,"cause":"PACED"}]}}"#
        );
        assert_eq!(String::from_utf8(response.to_json()).unwrap(), expected);
        // As the JSON engine writes it.
        assert_eq!(json::to_string(&response).unwrap(), expected);
        assert_eq!(
            String::from_utf8(response.into_json_text()).unwrap(),
            expected
        );
    }
}
