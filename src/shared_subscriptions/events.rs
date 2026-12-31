// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The events that a topic keeps, with what each of them came to for the groups.
//!
//! Nothing in here locks, waits or depends on the type of the events. The numbers of the
//! events go up by one, also for those that are not kept.
//!
//! [`Delivery::Every`] keeps them in their order, up to a capacity. [`Delivery::Latest`] is the
//! same with a capacity of 1: what it does not keep any more was replaced by a newer event.
//! [`Delivery::LatestByKey`] keeps the newest event of each key, and nothing of those before. So
//! a subscriber that is behind finds in the topic what it is to be sent, and to send an event
//! costs nothing for each of the subscribers.
//!
//! How far a subscriber is says its [`Reader`]. An event is there until all have taken it,
//! unless the topic keeps it for those who come later.
//!
//! [`Delivery::Every`]: super::Delivery::Every
//! [`Delivery::Latest`]: super::Delivery::Latest
//! [`Delivery::LatestByKey`]: super::Delivery::LatestByKey

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    mem::take,
    sync::Arc,
};

use super::{
    delivery::{Line, Mode},
    pace::ConflationKey,
    topic::Resolution,
};
use crate::{hash::HashMap, shared_subscriptions::AnyEvent};

/// An event for as long as someone has not taken it.
pub(super) struct Entry {
    pub(super) event: AnyEvent,
    /// How many members have yet to take it.
    left: usize,
    /// By the numbers of the groups. The place of one whose members all took the event stays,
    /// so that nothing is moved for it.
    slots: Vec<Slot>,
    /// How long the answers in the slots are.
    bytes: usize,
}

struct Slot {
    group: u64,
    left: usize,
    resolution: Option<Arc<Resolution>>,
    /// How long the answer is, once it is there.
    bytes: usize,
    /// The answer is not one for those who come later.
    has_failed: bool,
}

impl Slot {
    const fn new(group: u64, left: usize) -> Self {
        Self {
            group,
            left,
            resolution: None,
            bytes: 0,
            has_failed: false,
        }
    }
}

/// How an event was resolved for a group.
#[derive(Clone, Copy)]
pub(super) struct Outcome {
    /// How long the answer is.
    pub(super) bytes: usize,
    /// There is no answer, or one with errors.
    pub(super) has_failed: bool,
}

impl Entry {
    /// `groups` has their numbers in order, with how many members each has.
    pub(super) fn new(
        event: AnyEvent,
        members: usize,
        groups: impl Iterator<Item = (u64, usize)>,
    ) -> Self {
        Self {
            event,
            left: members,
            slots: groups.map(|(group, left)| Slot::new(group, left)).collect(),
            bytes: 0,
        }
    }

    fn slot(&mut self, group: u64) -> Option<&mut Slot> {
        let slots = &mut self.slots;
        let at = slots.binary_search_by_key(&group, |slot| slot.group).ok()?;
        slots.get_mut(at)
    }

    /// Counts one more member of a group, which is one of those that have yet to take it.
    pub(super) fn add(&mut self, group: u64) {
        match self.slots.binary_search_by_key(&group, |slot| slot.group) {
            Ok(at) => self.slots[at].left += 1,
            Err(at) => self.slots.insert(at, Slot::new(group, 1)),
        }
    }

    /// What it comes to for a group, once a member asked for that.
    pub(super) fn resolution(&mut self, group: u64) -> Option<&mut Option<Arc<Resolution>>> {
        self.slot(group).map(|slot| &mut slot.resolution)
    }

    /// Lets go of the answers that nobody has yet to take.
    fn release(&mut self, bytes: &mut usize, dropped: &mut Dropped) {
        for slot in &mut self.slots {
            if slot.left == 0 {
                let of_slot = take(&mut slot.bytes);
                self.bytes -= of_slot;
                *bytes -= of_slot;
                dropped.resolutions.extend(slot.resolution.take());
            }
        }
    }
}

/// What is to be dropped once the topic is not locked, as it may be code of the application
/// that uses the topic.
#[derive(Default)]
pub(super) struct Dropped {
    pub(super) entries: Vec<Entry>,
    pub(super) keys: Vec<ConflationKey>,
    pub(super) resolutions: Vec<Arc<Resolution>>,
}

/// How many events a member does not get.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Gap {
    /// They were no longer kept, and some of these it should have had.
    pub(super) lagged: u64,
    /// There was a newer one instead.
    pub(super) conflated: u64,
}

/// How far a member is.
#[derive(Default)]
pub(super) struct Reader {
    /// The number of the first event that it has not seen.
    next: u64,
    /// The keys that it has seen and not taken. There is nothing for one that keeps up.
    waiting: Option<Box<Waiting>>,
}

#[derive(Default)]
struct Waiting {
    line: Line,
    /// [`Latest::losses`] when it was looked at last.
    losses: u64,
}

pub(super) struct Events {
    /// The number of the next event.
    end: u64,
    /// How long the answers are that are kept with the events.
    bytes: usize,
    max_bytes: usize,
    /// The newest event, or that of each key, stays for those who come later.
    replay: bool,
    kept: Kept,
}

enum Kept {
    InOrder {
        entries: VecDeque<Entry>,
        capacity: usize,
        /// The capacity is 1, for [`super::Delivery::Latest`].
        only_latest: bool,
    },
    ByKey(Box<Latest>),
}

/// The newest event of each key.
///
/// It has some 200 bytes for a key, beside the key and the event. No memory is reserved.
struct Latest {
    max_keys: usize,
    /// The numbers of the keys. One that comes again after it was forgotten has a new one.
    keys: HashMap<ConflationKey, u64>,
    /// By the numbers of the keys.
    newest: HashMap<u64, Newest>,
    /// The numbers of the keys, by those of their events. So the first one had no event for
    /// the longest time.
    order: BTreeMap<u64, u64>,
    /// The numbers of the events that have, or had, an answer.
    with_bytes: BTreeSet<u64>,
    /// The number of the last key.
    last_key: u64,
    /// How many events there were that some member had yet to take when they were let go of.
    losses: u64,
    /// The number after the newest of these.
    lost_before: u64,
}

struct Newest {
    key: ConflationKey,
    /// Of the event.
    number: u64,
    entry: Entry,
}

impl Events {
    pub(super) fn new(mode: &Mode, capacity: usize, max_bytes: usize, replay: bool) -> Self {
        let in_order = |capacity, only_latest| Kept::InOrder {
            entries: VecDeque::new(),
            capacity,
            only_latest,
        };
        Self {
            end: 0,
            bytes: 0,
            max_bytes,
            replay,
            kept: match mode {
                Mode::Every => in_order(capacity, false),
                Mode::Latest => in_order(1, true),
                Mode::LatestByKey { max_keys, .. } => Kept::ByKey(Box::new(Latest {
                    max_keys: *max_keys,
                    keys: HashMap::default(),
                    newest: HashMap::default(),
                    order: BTreeMap::new(),
                    with_bytes: BTreeSet::new(),
                    last_key: 0,
                    losses: 0,
                    lost_before: 0,
                })),
            },
        }
    }

    /// Whether there is one.
    pub(super) fn has_any(&self) -> bool {
        match &self.kept {
            Kept::InOrder { entries, .. } => !entries.is_empty(),
            Kept::ByKey(latest) => !latest.newest.is_empty(),
        }
    }

    /// One that gets what is sent from here on, after the newest events if these are kept for
    /// it.
    pub(super) fn reader(&mut self) -> Reader {
        let mut reader = Reader {
            next: self.end,
            waiting: None,
        };
        if !self.replay {
            return reader;
        }
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                if let Some(newest) = entries.back_mut() {
                    newest.left += 1;
                    reader.next -= 1;
                }
            }
            Kept::ByKey(latest) => {
                let mut line = Line::default();
                for key in latest.order.values() {
                    if let Some(newest) = latest.newest.get_mut(key) {
                        newest.entry.left += 1;
                        line.offer(*key);
                    }
                }
                let losses = latest.losses;
                let waiting = Waiting { line, losses };
                reader.waiting = (!waiting.line.is_empty()).then(|| Box::new(waiting));
            }
        }
        reader
    }

    /// Takes an event that is sent, with its key if the events have any.
    pub(super) fn add(&mut self, key: &ConflationKey, entry: Entry, dropped: &mut Dropped) {
        let number = self.end;
        match &mut self.kept {
            Kept::InOrder {
                entries, capacity, ..
            } => {
                if entries.len() >= *capacity {
                    drop_first(entries, &mut self.bytes, dropped);
                }
                // What is kept for those who come later is only the newest one.
                if self.replay
                    && let Some(newest) = entries.back_mut()
                {
                    newest.release(&mut self.bytes, dropped);
                }
                entries.push_back(entry);
            }
            Kept::ByKey(latest) => {
                // What may call code of the application, which could panic, is before all that
                // it would leave half done.
                let id = match latest.keys.get(key) {
                    Some(id) => *id,
                    None => {
                        if latest.newest.len() >= latest.max_keys {
                            latest.drop_first(&mut self.bytes, dropped);
                        }
                        latest.last_key += 1;
                        latest.keys.insert(key.clone(), latest.last_key);
                        latest.last_key
                    }
                };
                let newest = Newest {
                    key: key.clone(),
                    number,
                    entry,
                };
                latest.order.insert(number, id);
                if let Some(older) = latest.newest.insert(id, newest) {
                    latest.order.remove(&older.number);
                    latest.with_bytes.remove(&older.number);
                    self.bytes -= older.entry.bytes;
                    dropped.keys.push(older.key);
                    dropped.entries.push(older.entry);
                }
            }
        }
        self.end += 1;
        self.drain(dropped);
    }

    /// The number of the event that a member takes next, which is there. It is to be taken at
    /// once, with [`Events::take`]. `None` if there is none.
    pub(super) fn next(&mut self, reader: &mut Reader, gap: &mut Gap) -> Option<u64> {
        let end = self.end;
        match &mut self.kept {
            Kept::InOrder {
                entries,
                only_latest,
                ..
            } => {
                let first = end - entries.len() as u64;
                if reader.next < first {
                    let missed = match only_latest {
                        true => &mut gap.conflated,
                        false => &mut gap.lagged,
                    };
                    *missed += first - reader.next;
                    reader.next = first;
                }
                let next = reader.next;
                (next < end).then(|| {
                    reader.next += 1;
                    next
                })
            }
            Kept::ByKey(latest) => latest.next(end, reader, gap),
        }
    }

    /// The event with a number, if it is still there.
    pub(super) fn get(&mut self, number: u64) -> Option<&mut Entry> {
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                let first = self.end - entries.len() as u64;
                // There are not more entries than the capacity, which is a `usize`.
                entries.get_mut(number.checked_sub(first)? as usize)
            }
            Kept::ByKey(latest) => {
                let key = latest.order.get(&number)?;
                latest.newest.get_mut(key).map(|newest| &mut newest.entry)
            }
        }
    }

    /// The key of an event that is there. `None` if the events have none.
    pub(super) fn key(&self, number: u64) -> Option<&ConflationKey> {
        match &self.kept {
            Kept::InOrder { .. } => None,
            Kept::ByKey(latest) => {
                let key = latest.order.get(&number)?;
                latest.newest.get(key).map(|newest| &newest.key)
            }
        }
    }

    /// Counts one member less that has yet to take an event. What the group came to goes with
    /// its last member, unless it is kept for those who come later.
    pub(super) fn take(&mut self, number: u64, group: Option<u64>, dropped: &mut Dropped) {
        let (replay, mut bytes) = (self.replay, self.bytes);
        let is_newest = match &self.kept {
            Kept::InOrder { .. } => number + 1 == self.end,
            Kept::ByKey(_) => true,
        };
        let Some(entry) = self.get(number) else {
            return;
        };
        entry.take(group, replay && is_newest, &mut bytes, dropped);
        let is_done = entry.left == 0 && !replay;
        self.bytes = bytes;
        match &mut self.kept {
            Kept::InOrder { .. } => self.drain(dropped),
            Kept::ByKey(latest) => {
                if is_done {
                    latest.remove(number, &mut self.bytes, dropped);
                }
            }
        }
    }

    /// Goes over the events that a member has yet to take.
    fn for_waiting(&mut self, reader: &Reader, mut each: impl FnMut(u64, &mut Entry)) {
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                let first = self.end - entries.len() as u64;
                let seen = reader.next.saturating_sub(first) as usize;
                for (number, entry) in (first..).zip(entries).skip(seen) {
                    each(number, entry);
                }
            }
            Kept::ByKey(latest) => {
                for (number, key) in latest.order.range(reader.next..) {
                    if let Some(newest) = latest.newest.get_mut(key) {
                        each(*number, &mut newest.entry);
                    }
                }
                for key in reader.waiting.iter().flat_map(|it| it.line.iter()) {
                    if let Some(newest) = latest.newest.get_mut(&key)
                        && newest.number < reader.next
                    {
                        each(newest.number, &mut newest.entry);
                    }
                }
            }
        }
    }

    /// The member is one of a group from here on.
    pub(super) fn join(&mut self, reader: &Reader, group: u64) {
        self.for_waiting(reader, |_, entry| entry.add(group));
    }

    /// A member that takes nothing any more. If it was the last one of its group, that is gone
    /// after this.
    pub(super) fn leave(&mut self, reader: &Reader, group: Option<u64>, dropped: &mut Dropped) {
        let mut waiting = Vec::new();
        self.for_waiting(reader, |number, _| waiting.push(number));
        // The oldest one is the last to go, so that nothing before the others changes.
        for number in waiting.into_iter().rev() {
            self.take(number, group, dropped);
        }
    }

    /// Forgets a group that is gone. Only the events that are kept for those who come later
    /// could have it for longer than they have members.
    pub(super) fn forget_group(&mut self, group: u64, dropped: &mut Dropped) {
        if !self.replay {
            return;
        }
        let bytes = &mut self.bytes;
        let forget = |entry: &mut Entry| {
            let slots = &mut entry.slots;
            if let Ok(at) = slots.binary_search_by_key(&group, |slot| slot.group) {
                let slot = slots.remove(at);
                if slots.is_empty() {
                    *slots = Vec::new();
                }
                entry.bytes -= slot.bytes;
                *bytes -= slot.bytes;
                dropped.resolutions.extend(slot.resolution);
            }
        };
        match &mut self.kept {
            Kept::InOrder { entries, .. } => entries.iter_mut().for_each(forget),
            Kept::ByKey(latest) => {
                let newest = latest.newest.values_mut();
                newest.map(|newest| &mut newest.entry).for_each(forget);
            }
        }
    }

    /// Takes note of what an event came to for a group. If the answers are too long together,
    /// the oldest events go that have any, but not the last of these.
    pub(super) fn resolved(
        &mut self,
        number: u64,
        group: u64,
        outcome: Outcome,
        dropped: &mut Dropped,
    ) {
        let Some(entry) = self.get(number) else {
            return;
        };
        let Some(slot) = entry.slot(group) else {
            return;
        };
        slot.has_failed = outcome.has_failed;
        if slot.left == 0 && outcome.has_failed {
            // It is only for those who wait for it now.
            dropped.resolutions.extend(slot.resolution.take());
        }
        if slot.resolution.is_none() {
            return;
        }
        slot.bytes = outcome.bytes;
        entry.bytes += outcome.bytes;
        self.bytes += outcome.bytes;
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                while self.bytes > self.max_bytes && entries.len() > 1 {
                    drop_first(entries, &mut self.bytes, dropped);
                }
            }
            Kept::ByKey(latest) => {
                latest.with_bytes.insert(number);
                while self.bytes > self.max_bytes && latest.with_bytes.len() > 1 {
                    latest.drop_bytes(&mut self.bytes, dropped);
                }
            }
        }
    }

    /// Nobody comes later, so what all members have taken is not kept any more.
    pub(super) fn end_replay(&mut self, dropped: &mut Dropped) {
        self.replay = false;
        self.drain(dropped);
        let bytes = &mut self.bytes;
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                for entry in entries {
                    entry.release(bytes, dropped);
                }
            }
            Kept::ByKey(latest) => {
                let mut taken = Vec::new();
                for newest in latest.newest.values_mut() {
                    newest.entry.release(bytes, dropped);
                    if newest.entry.left == 0 {
                        taken.push(newest.number);
                    }
                }
                for number in taken {
                    latest.remove(number, bytes, dropped);
                }
            }
        }
    }

    /// Lets go of the events that all members have taken. In their order these are the first
    /// ones.
    fn drain(&mut self, dropped: &mut Dropped) {
        let Kept::InOrder { entries, .. } = &mut self.kept else {
            return;
        };
        let least = usize::from(self.replay);
        while entries.len() > least && entries.front().is_some_and(|entry| entry.left == 0) {
            drop_first(entries, &mut self.bytes, dropped);
        }
        if entries.is_empty() {
            *entries = VecDeque::new();
        }
    }
}

impl Entry {
    fn take(&mut self, group: Option<u64>, keeps: bool, bytes: &mut usize, dropped: &mut Dropped) {
        self.left = self.left.saturating_sub(1);
        let Some(slot) = group.and_then(|group| self.slot(group)) else {
            return;
        };
        slot.left = slot.left.saturating_sub(1);
        if slot.left > 0 || (keeps && !slot.has_failed) {
            return;
        }
        let of_slot = take(&mut slot.bytes);
        dropped.resolutions.extend(slot.resolution.take());
        self.bytes -= of_slot;
        *bytes -= of_slot;
    }
}

/// Lets go of the oldest event, also if someone has yet to take it.
fn drop_first(entries: &mut VecDeque<Entry>, bytes: &mut usize, dropped: &mut Dropped) {
    if let Some(entry) = entries.pop_front() {
        *bytes -= entry.bytes;
        dropped.entries.push(entry);
    }
}

impl Latest {
    /// See [`Events::next`]. The member has seen all events after this, and those that it has
    /// not taken are the newest ones of the keys in its line.
    fn next(&self, end: u64, reader: &mut Reader, gap: &mut Gap) -> Option<u64> {
        let start = std::mem::replace(&mut reader.next, end);
        if let Some(waiting) = &mut reader.waiting
            && waiting.losses != self.losses
        {
            waiting.losses = self.losses;
            gap.lagged += waiting.line.retain(|key| self.newest.contains_key(&key));
        }
        let mut new = self.order.range(start..).map(|(_, key)| *key);
        let is_idle = reader.waiting.as_ref();
        let is_idle = is_idle.is_none_or(|waiting| waiting.line.is_empty());
        let first = is_idle.then(|| new.next()).flatten();
        let second = first.and_then(|_| new.next());
        let mut came = 0;
        // Mostly there is one for a member that keeps up, which needs no line.
        let key = if is_idle && second.is_none() {
            came += u64::from(first.is_some());
            first
        } else {
            let waiting = reader.waiting.get_or_insert_default();
            waiting.losses = self.losses;
            for key in first.into_iter().chain(second).chain(new) {
                came += u64::from(waiting.line.offer(key));
            }
            waiting.line.take()
        };
        let missed = (end - start).saturating_sub(came);
        match self.lost_before > start {
            true => gap.lagged += missed,
            false => gap.conflated += missed,
        }
        self.newest.get(&key?).map(|newest| newest.number)
    }

    /// Lets go of the event that was sent the longest ago.
    fn drop_first(&mut self, bytes: &mut usize, dropped: &mut Dropped) {
        if let Some((number, _)) = self.order.first_key_value() {
            self.remove(*number, bytes, dropped);
        }
    }

    /// Makes the answers shorter, by those of one event. The event goes with them if someone
    /// has yet to take one of them.
    fn drop_bytes(&mut self, bytes: &mut usize, dropped: &mut Dropped) {
        let Some(number) = self.with_bytes.pop_first() else {
            return;
        };
        let newest = self.order.get(&number);
        let newest = newest.and_then(|key| self.newest.get_mut(key));
        if let Some(Newest { entry, .. }) = newest {
            entry.release(bytes, dropped);
            if entry.bytes > 0 {
                self.remove(number, bytes, dropped);
            }
        }
    }

    fn remove(&mut self, number: u64, bytes: &mut usize, dropped: &mut Dropped) {
        let Some(id) = self.order.get(&number).copied() else {
            return;
        };
        // First what may call code of the application, which could panic.
        if let Some(newest) = self.newest.get(&id)
            && let Some((key, _)) = self.keys.remove_entry(&newest.key)
        {
            dropped.keys.push(key);
        }
        self.order.remove(&number);
        self.with_bytes.remove(&number);
        if let Some(newest) = self.newest.remove(&id) {
            if newest.entry.left > 0 {
                self.losses += 1;
                self.lost_before = self.lost_before.max(number + 1);
            }
            *bytes -= newest.entry.bytes;
            dropped.keys.push(newest.key);
            dropped.entries.push(newest.entry);
        }
        // Memory follows use.
        let len = self.newest.len();
        if self.newest.capacity() > 64 && len < self.newest.capacity() / 4 {
            self.newest.shrink_to(len * 2);
            self.keys.shrink_to(len * 2);
        }
    }
}
