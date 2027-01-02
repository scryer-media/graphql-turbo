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
//! The answers of the groups are with the events, and their bytes are bounded by [`Answers`].
//! If they are too long, an answer goes, and its event stays: the members of the group that have
//! yet to take it have it resolved once more. So no group and no scope has fewer events because
//! of what another one asks for.
//!
//! [`Delivery::Every`]: super::Delivery::Every
//! [`Delivery::Latest`]: super::Delivery::Latest
//! [`Delivery::LatestByKey`]: super::Delivery::LatestByKey

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use super::{
    answers::{AnswerOf, Answers},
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
}

struct Slot {
    group: u64,
    left: usize,
    /// `None` if no member asked for it yet, or if there was no room to keep it.
    resolution: Option<Arc<Resolution>>,
    /// Which one that is, or was, by the number that [`Entry::resolution`] gave it.
    asked: u64,
    known: Known,
}

/// What a group knows of an event beside its answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Known {
    Nothing,
    /// The resolution is not one for those who come later: its answer has errors, or it was not
    /// finished.
    NotForLater,
    /// A resolver panicked. What it did before must not be done again, so this stays for as long
    /// as the event does, whoever comes.
    Panicked,
}

impl Slot {
    const fn new(group: u64, left: usize) -> Self {
        Self {
            group,
            left,
            resolution: None,
            asked: 0,
            known: Known::Nothing,
        }
    }
}

impl Slot {
    const fn answer(&self, event: u64) -> AnswerOf {
        AnswerOf {
            group: self.group,
            event,
        }
    }

    fn release(&mut self, number: u64, answers: &mut Answers, dropped: &mut Dropped) {
        if let Some(resolution) = self.forget() {
            answers.remove(self.answer(number));
            dropped.resolutions.push(resolution);
        }
    }

    /// The next one to ask has it resolved, unless a resolver panicked.
    fn forget(&mut self) -> Option<Arc<Resolution>> {
        if self.known != Known::Panicked {
            self.known = Known::Nothing;
        }
        self.resolution.take()
    }
}

/// How an event was resolved for a group.
#[derive(Clone, Copy)]
pub(super) enum Outcome {
    /// There is no answer, as the work was dropped before it was done. Either nobody waits for
    /// it any more, or the runtime did not run it.
    Dropped,
    /// There is no answer, and to resolve the event again is not to be tried.
    Panicked,
    Answer {
        bytes: usize,
        has_errors: bool,
    },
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
        }
    }

    fn slot(&mut self, group: u64) -> Option<&mut Slot> {
        Self::slot_of(&mut self.slots, group)
    }

    fn slot_of(slots: &mut [Slot], group: u64) -> Option<&mut Slot> {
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

    /// What it comes to for a group. The first member to ask has it resolved by `start`, which
    /// gets the event and the number of the resolution, for [`Events::resolved`]. `asked` is that of the last
    /// one of the topic.
    pub(super) fn resolution(
        &mut self,
        group: u64,
        asked: &mut u64,
        start: impl FnOnce(&AnyEvent, u64) -> Option<Arc<Resolution>>,
    ) -> Option<Arc<Resolution>> {
        let slot = Self::slot_of(&mut self.slots, group)?;
        if slot.resolution.is_none() {
            slot.resolution = if slot.known == Known::Panicked {
                Some(Resolution::failed())
            } else {
                *asked += 1;
                slot.asked = *asked;
                start(&self.event, *asked)
            };
        }
        slot.resolution.clone()
    }

    /// Lets go of the answers that nobody has yet to take.
    fn release(&mut self, number: u64, answers: &mut Answers, dropped: &mut Dropped) {
        for slot in &mut self.slots {
            if slot.left == 0 {
                slot.release(number, answers, dropped);
            }
        }
    }

    /// The event is let go of, with its answers.
    fn gone(&self, number: u64, answers: &mut Answers) {
        for slot in &self.slots {
            if slot.resolution.is_some() {
                answers.remove(slot.answer(number));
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
    /// Those that are kept with the events.
    answers: Answers,
    /// The newest event, or that of each key, stays for those who come later.
    replay: bool,
    /// The number after the newest event for which a resolver panicked.
    panicked_before: u64,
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
///
/// If there is no room for the event of a key, and some members have yet to take it, the key
/// stays without it. A newer event of the key makes up for the loss: it is what these members
/// are to have, and their place in the line is still that of the key. If there is none when a
/// member comes to it, that one has lagged. So the key is there until these members were all
/// told.
///
/// There are at most `max_keys` of these keys. If one more is let go of, no member that has not
/// seen it can have the newest event of so many keys any more. So it has lagged for sure,
/// whatever comes later.
struct Latest {
    max_keys: usize,
    /// The numbers of the keys. One that comes again after it was forgotten has a new one.
    keys: HashMap<ConflationKey, u64>,
    /// By the numbers of the keys.
    newest: HashMap<u64, Newest>,
    /// The numbers of the keys, by those of their events. So the first one had no event for
    /// the longest time.
    order: BTreeMap<u64, u64>,
    /// The number of the last key.
    last_key: u64,
    /// The keys whose newest event is gone, by their numbers.
    lost: HashMap<u64, Lost>,
    /// The numbers of these keys, by those of the events.
    lost_order: BTreeMap<u64, u64>,
    /// How often a key was lost.
    losses: u64,
    /// The number after the newest event whose key was lost and is not there any more.
    forgotten_before: u64,
}

struct Lost {
    key: ConflationKey,
    /// Of the event.
    number: u64,
    /// How many members have yet to be told.
    left: usize,
}

struct Newest {
    key: ConflationKey,
    /// Of the event.
    number: u64,
    entry: Entry,
}

impl Events {
    pub(super) fn new(mode: &Mode, capacity: usize, answers: Answers, replay: bool) -> Self {
        let in_order = |capacity, only_latest| Kept::InOrder {
            entries: VecDeque::new(),
            capacity,
            only_latest,
        };
        Self {
            end: 0,
            answers,
            replay,
            panicked_before: 0,
            kept: match mode {
                Mode::Every => in_order(capacity, false),
                Mode::Latest => in_order(1, true),
                Mode::LatestByKey { max_keys, .. } => Kept::ByKey(Box::new(Latest {
                    max_keys: *max_keys,
                    keys: HashMap::default(),
                    newest: HashMap::default(),
                    order: BTreeMap::new(),
                    last_key: 0,
                    lost: HashMap::default(),
                    lost_order: BTreeMap::new(),
                    losses: 0,
                    forgotten_before: 0,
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
        let answers = &mut self.answers;
        match &mut self.kept {
            Kept::InOrder {
                entries, capacity, ..
            } => {
                if entries.len() >= *capacity {
                    drop_first(entries, number, answers, dropped);
                }
                // What is kept for those who come later is only the newest one.
                if self.replay
                    && let Some(newest) = entries.back_mut()
                {
                    newest.release(number.saturating_sub(1), answers, dropped);
                }
                entries.push_back(entry);
            }
            Kept::ByKey(latest) => {
                // What may call code of the application, which could panic, is before all that
                // it would leave half done.
                let known = latest.keys.get(key).copied();
                if let Some(id) = known {
                    // This one is what the members are to have instead.
                    dropped.keys.extend(latest.found(id));
                }
                let is_there = known.is_some_and(|id| latest.newest.contains_key(&id));
                if !is_there && latest.newest.len() >= latest.max_keys {
                    latest.drop_first(answers, dropped);
                }
                let id = known.unwrap_or_else(|| {
                    latest.last_key += 1;
                    latest.keys.insert(key.clone(), latest.last_key);
                    latest.last_key
                });
                let newest = Newest {
                    key: key.clone(),
                    number,
                    entry,
                };
                latest.order.insert(number, id);
                if let Some(older) = latest.newest.insert(id, newest) {
                    latest.order.remove(&older.number);
                    older.entry.gone(older.number, answers);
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
    pub(super) fn next(
        &mut self,
        reader: &mut Reader,
        gap: &mut Gap,
        dropped: &mut Dropped,
    ) -> Option<u64> {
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
            Kept::ByKey(latest) => latest.next(end, reader, gap, dropped),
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
        let replay = self.replay;
        let is_newest = match &self.kept {
            Kept::InOrder { .. } => number + 1 == self.end,
            Kept::ByKey(_) => true,
        };
        let Some(entry) = self.get(number) else {
            return;
        };
        let answer = entry.take(group, replay && is_newest);
        let is_done = entry.left == 0 && !replay;
        if let Some((answer, group)) = answer {
            let event = number;
            self.answers.remove(AnswerOf { group, event });
            dropped.resolutions.push(answer);
        }
        match &mut self.kept {
            Kept::InOrder { .. } => self.drain(dropped),
            Kept::ByKey(latest) => {
                if is_done {
                    latest.remove(number, &mut self.answers, dropped);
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
        if let Kept::ByKey(latest) = &mut self.kept {
            let unseen = latest.lost_order.range(reader.next..).map(|(_, key)| *key);
            let line = reader.waiting.iter().flat_map(|it| it.line.iter());
            let is_seen = |key: &u64| {
                latest
                    .lost
                    .get(key)
                    .is_some_and(|it| it.number < reader.next)
            };
            let lost: Vec<_> = unseen.chain(line.filter(is_seen)).collect();
            for key in lost {
                latest.told(key, dropped);
            }
        }
    }

    /// Forgets a group that is gone, but for the events for which one of its resolvers panicked.
    /// Gives the numbers of these. Only the events that are kept for those who come later could
    /// have something else of it, as they are there for longer than they have members.
    pub(super) fn forget_group(&mut self, group: u64, dropped: &mut Dropped) -> Vec<u64> {
        let mut panicked = Vec::new();
        if !self.replay && self.panicked_before <= self.first() {
            return panicked;
        }
        let answers = &mut self.answers;
        let mut forget = |number: u64, entry: &mut Entry| {
            let slots = &mut entry.slots;
            if let Ok(at) = slots.binary_search_by_key(&group, |slot| slot.group) {
                slots[at].release(number, answers, dropped);
                if slots[at].known == Known::Panicked {
                    panicked.push(number);
                    return;
                }
                slots.remove(at);
                if slots.is_empty() {
                    *slots = Vec::new();
                }
            }
        };
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                let first = self.end - entries.len() as u64;
                for (number, entry) in (first..).zip(entries) {
                    forget(number, entry);
                }
            }
            Kept::ByKey(latest) => {
                for newest in latest.newest.values_mut() {
                    forget(newest.number, &mut newest.entry);
                }
            }
        }
        panicked
    }

    /// Forgets also that a resolver of the group, which is gone, panicked for these events.
    pub(super) fn forget_panics(&mut self, group: u64, events: &[u64]) {
        for number in events {
            if let Some(entry) = self.get(*number) {
                entry.slots.retain(|slot| slot.group != group);
            }
        }
    }

    /// The number of the oldest event, or of the next one if there is none.
    fn first(&self) -> u64 {
        match &self.kept {
            Kept::InOrder { entries, .. } => self.end - entries.len() as u64,
            Kept::ByKey(latest) => {
                let first = latest.order.first_key_value();
                first.map_or(self.end, |(number, _)| *number)
            }
        }
    }

    /// Takes note of what an event came to for a group. If the answers are too long together,
    /// some of them go, see [`Answers`], and maybe this one. Who waits for it already has it in
    /// any case.
    ///
    /// That a resolver panicked has no length, and stays for as long as the event does.
    ///
    /// `asked` says which resolution it was. The event may have been resolved again meanwhile,
    /// and then the answer that is there, or will be, is that of the later one. Nothing of an
    /// older one changes that, but it is still true of it that a resolver panicked.
    pub(super) fn resolved(
        &mut self,
        number: u64,
        group: u64,
        asked: u64,
        outcome: Outcome,
        dropped: &mut Dropped,
    ) {
        let Some(entry) = self.get(number) else {
            return;
        };
        let Some(slot) = entry.slot(group) else {
            return;
        };
        let is_last = slot.asked == asked;
        if let Outcome::Panicked = outcome {
            slot.known = Known::Panicked;
            if is_last && slot.left == 0 {
                dropped.resolutions.extend(slot.forget());
            }
            self.panicked_before = self.panicked_before.max(number + 1);
            return;
        }
        if !is_last || slot.resolution.is_none() {
            return;
        }
        if slot.known != Known::Panicked {
            slot.known = match outcome {
                Outcome::Answer {
                    has_errors: false, ..
                } => Known::Nothing,
                Outcome::Dropped | Outcome::Answer { .. } | Outcome::Panicked => Known::NotForLater,
            };
        }
        if slot.left == 0 && slot.known != Known::Nothing {
            // It is only for those who wait for it now.
            dropped.resolutions.extend(slot.forget());
            return;
        }
        let answer = slot.answer(number);
        let Outcome::Answer { bytes, .. } = outcome else {
            return;
        };
        let mut too_long = match self.answers.add(answer, bytes) {
            true => self.answers.too_long(),
            false => Some(answer),
        };
        while let Some(answer) = too_long {
            self.forget(answer, dropped);
            too_long = self.answers.too_long();
        }
    }

    /// Lets go of an answer as there is too much in all, see [`Holder::let_go`].
    ///
    /// [`Holder::let_go`]: super::answers::Holder::let_go
    pub(super) fn let_go(&mut self, bytes: usize, dropped: &mut Dropped) {
        if let Some(answer) = self.answers.for_others(bytes) {
            self.forget(answer, dropped);
        }
    }

    /// Lets go of an answer that is not counted any more.
    fn forget(&mut self, answer: AnswerOf, dropped: &mut Dropped) {
        let slot = self.get(answer.event);
        let slot = slot.and_then(|entry| entry.slot(answer.group));
        dropped.resolutions.extend(slot.and_then(Slot::forget));
    }

    /// Nobody comes later, so what all members have taken is not kept any more.
    pub(super) fn end_replay(&mut self, dropped: &mut Dropped) {
        self.replay = false;
        self.drain(dropped);
        let answers = &mut self.answers;
        match &mut self.kept {
            Kept::InOrder { entries, .. } => {
                let first = self.end - entries.len() as u64;
                for (number, entry) in (first..).zip(entries) {
                    entry.release(number, answers, dropped);
                }
            }
            Kept::ByKey(latest) => {
                let mut taken = Vec::new();
                for newest in latest.newest.values_mut() {
                    newest.entry.release(newest.number, answers, dropped);
                    if newest.entry.left == 0 {
                        taken.push(newest.number);
                    }
                }
                for number in taken {
                    latest.remove(number, answers, dropped);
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
            drop_first(entries, self.end, &mut self.answers, dropped);
        }
        if entries.is_empty() {
            *entries = VecDeque::new();
        }
    }
}

impl Entry {
    /// Gives the answer of the group that nobody is to have any more, if there is one.
    fn take(&mut self, group: Option<u64>, keeps: bool) -> Option<(Arc<Resolution>, u64)> {
        self.left = self.left.saturating_sub(1);
        let slot = self.slot(group?)?;
        slot.left = slot.left.saturating_sub(1);
        if slot.left > 0 || (keeps && slot.known == Known::Nothing) {
            return None;
        }
        Some((slot.forget()?, slot.group))
    }
}

/// Lets go of the oldest event, also if someone has yet to take it. `end` is the number after
/// that of the newest one.
fn drop_first(
    entries: &mut VecDeque<Entry>,
    end: u64,
    answers: &mut Answers,
    dropped: &mut Dropped,
) {
    let first = end - entries.len() as u64;
    if let Some(entry) = entries.pop_front() {
        entry.gone(first, answers);
        dropped.entries.push(entry);
    }
}

impl Latest {
    /// See [`Events::next`]. The member has seen all events after this, and those that it has
    /// not taken are the newest ones of the keys in its line.
    fn next(
        &mut self,
        end: u64,
        reader: &mut Reader,
        gap: &mut Gap,
        dropped: &mut Dropped,
    ) -> Option<u64> {
        let start = std::mem::replace(&mut reader.next, end);
        let lost = self.lost_order.range(start..).map(|(_, key)| *key);
        let mut lost: Vec<u64> = lost.collect();
        let lagged = lost.len() as u64;
        if let Some(waiting) = &mut reader.waiting
            && waiting.losses != self.losses
        {
            waiting.losses = self.losses;
            for key in waiting.line.retain(|key| self.newest.contains_key(&key)) {
                match self.lost.get(&key) {
                    // A newer event of the key is among those that are lost.
                    Some(it) if it.number >= start => gap.conflated += 1,
                    Some(_) => {
                        gap.lagged += 1;
                        lost.push(key);
                    }
                    None => gap.lagged += 1,
                }
            }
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
        gap.lagged += lagged;
        let missed = (end - start).saturating_sub(came + lagged);
        // Which of these had a newer one is not known if there are keys that are forgotten.
        match self.forgotten_before > start {
            true => gap.lagged += missed,
            false => gap.conflated += missed,
        }
        for key in lost {
            self.told(key, dropped);
        }
        self.newest.get(&key?).map(|newest| newest.number)
    }

    /// One member less that has yet to be told that a key is lost.
    fn told(&mut self, id: u64, dropped: &mut Dropped) {
        if let Some(lost) = self.lost.get_mut(&id) {
            lost.left = lost.left.saturating_sub(1);
            if lost.left == 0 {
                self.forget(id, dropped);
            }
        }
    }

    /// Lets go of a key that is lost.
    fn forget(&mut self, id: u64, dropped: &mut Dropped) {
        // First what may call code of the application, which could panic.
        if let Some(lost) = self.lost.get(&id)
            && let Some((key, _)) = self.keys.remove_entry(&lost.key)
        {
            dropped.keys.push(key);
        }
        dropped.keys.extend(self.found(id));
        self.give_back();
    }

    /// A key is not lost any more.
    fn found(&mut self, id: u64) -> Option<ConflationKey> {
        let lost = self.lost.remove(&id)?;
        self.lost_order.remove(&lost.number);
        Some(lost.key)
    }

    /// Lets go of the event that was sent the longest ago.
    fn drop_first(&mut self, answers: &mut Answers, dropped: &mut Dropped) {
        if let Some((number, _)) = self.order.first_key_value() {
            self.remove(*number, answers, dropped);
        }
    }

    fn remove(&mut self, number: u64, answers: &mut Answers, dropped: &mut Dropped) {
        let Some(id) = self.order.get(&number).copied() else {
            return;
        };
        // First what may call code of the application, which could panic.
        if let Some(newest) = self.newest.get(&id) {
            if newest.entry.left == 0 {
                if let Some((key, _)) = self.keys.remove_entry(&newest.key) {
                    dropped.keys.push(key);
                }
            } else if self.lost.len() >= self.max_keys
                && let Some((number, key)) = self.lost_order.first_key_value()
            {
                let (number, key) = (*number, *key);
                self.forget(key, dropped);
                self.forgotten_before = self.forgotten_before.max(number + 1);
            }
        }
        self.order.remove(&number);
        if let Some(Newest { key, entry, .. }) = self.newest.remove(&id) {
            entry.gone(number, answers);
            let left = entry.left;
            dropped.entries.push(entry);
            if left > 0 {
                self.losses += 1;
                self.lost_order.insert(number, id);
                self.lost.insert(id, Lost { key, number, left });
            } else {
                dropped.keys.push(key);
            }
        }
        self.give_back();
    }

    /// Memory follows use.
    fn give_back(&mut self) {
        let len = self.keys.len();
        if self.keys.capacity() > 64 && len < self.keys.capacity() / 4 {
            self.newest.shrink_to(len * 2);
            self.lost.shrink_to(len * 2);
            self.keys.shrink_to(len * 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            answers::{Budget, Share},
            pace::KeyOf,
            topic::Topic,
        },
        *,
    };

    /// The later one is there for those who come later, and counted. An older one that ends after
    /// it neither takes its place nor has it uncounted.
    #[test]
    fn an_older_resolution_leaves_the_later_one_as_it_is() {
        let answer = |bytes| Outcome::Answer {
            bytes,
            has_errors: false,
        };
        for (older, panicked) in [
            (Outcome::Dropped, vec![]),
            (answer(9), vec![]),
            (Outcome::Panicked, vec![0]),
        ] {
            let budget = Budget::new(100);
            let share = Share::new(&budget, std::sync::Weak::<Topic>::new());
            let mut events = Events::new(&Mode::Every, 4, Answers::new(100, share), true);
            let (mut dropped, mut asked) = (Dropped::default(), 0);
            let entry = Entry::new(Arc::new(1), 1, std::iter::once((1, 1)));
            events.add(&ConflationKey::WHOLE_TOPIC, entry, &mut dropped);
            let mut ask = |events: &mut Events, number| {
                let entry = events.get(0).unwrap();
                let resolution = entry.resolution(1, &mut asked, |_, it| {
                    assert_eq!(it, number);
                    Some(Resolution::failed())
                });
                resolution.unwrap()
            };
            let first = ask(&mut events, 1);
            // The group is gone, and there is one again.
            assert_eq!(events.forget_group(1, &mut dropped), [0; 0]);
            events.get(0).unwrap().add(1);
            let second = ask(&mut events, 2);
            assert!(!Arc::ptr_eq(&first, &second));
            events.take(0, Some(1), &mut dropped);
            events.resolved(0, 1, 2, answer(5), &mut dropped);
            assert_eq!(budget.bytes(), 5);

            events.resolved(0, 1, 1, older, &mut dropped);
            assert_eq!(budget.bytes(), 5);
            assert!(Arc::ptr_eq(&second, &ask(&mut events, 3)));
            assert_eq!(events.forget_group(1, &mut dropped), panicked);
            assert_eq!(budget.bytes(), 0);
        }
    }

    /// Random steps against what the documentation says: a member lags once for each key whose
    /// newest event it can not have any more, and each other event that it is not given had a
    /// newer one. Nothing is left once all have seen all.
    #[test]
    fn a_member_lags_for_the_keys_that_it_misses() {
        const KEYS: u64 = 5;
        let mut seed = 1_u64;
        let mut random = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        for max_keys in [1, 2, 3, 4] {
            let share = Share::new(&Budget::new(0), std::sync::Weak::<Topic>::new());
            let answers = Answers::new(0, share);
            let key_of = KeyOf::new(|key: &u64| *key);
            let mode = Mode::LatestByKey { max_keys, key_of };
            let mut events = Events::new(&mode, 1, answers, false);
            let mut dropped = Dropped::default();
            // For each member the number after the newest event of each key that it was given or
            // told of, and how many events it had or missed.
            let mut members = [(); 3].map(|()| (Reader::default(), [0; KEYS as usize], 0, 0));
            // The same for the events of each key that were sent.
            let mut newest = [0; KEYS as usize];
            for step in 0..4_000 {
                let number = events.end;
                if random(2) == 0 && step < 3_900 {
                    let key = random(KEYS);
                    let event: AnyEvent = Arc::new(key);
                    let entry = Entry::new(event, members.len(), std::iter::empty());
                    events.add(&ConflationKey::new(key), entry, &mut dropped);
                    newest[key as usize] = number + 1;
                    continue;
                }
                let at = random(3) as usize;
                let (reader, seen, count, forgotten) = &mut members[at];
                let mut gap = Gap::default();
                let mut lagged = 0;
                for (seen, newest) in seen.iter_mut().zip(&newest) {
                    if *seen < *newest && events.get(*newest - 1).is_none() {
                        lagged += 1;
                        *seen = *newest;
                    }
                }
                let next = events.next(reader, &mut gap, &mut dropped);
                // If there were too many lost keys to know, what is told is not less.
                match lagged {
                    0 => assert_eq!(gap.lagged, 0, "{max_keys} {step}"),
                    _ => assert!(gap.lagged >= lagged),
                }
                let Kept::ByKey(latest) = &events.kept else {
                    unreachable!()
                };
                if std::mem::replace(forgotten, latest.forgotten_before) == *forgotten {
                    assert_eq!(gap.lagged, lagged, "{max_keys} {step}");
                }
                *count += gap.lagged + gap.conflated;
                let is_waiting = seen.iter().zip(&newest).any(|(seen, newest)| seen < newest);
                assert_eq!(next.is_some(), is_waiting);
                if let Some(number) = next {
                    let key = newest.iter().position(|it| *it == number + 1).unwrap();
                    assert!(seen[key] < newest[key]);
                    seen[key] = number + 1;
                    *count += 1;
                    events.take(number, None, &mut dropped);
                } else {
                    assert_eq!(*count, events.end);
                }
                let Kept::ByKey(latest) = &events.kept else {
                    unreachable!()
                };
                assert!(latest.lost.len() <= max_keys && latest.newest.len() <= max_keys);
                assert_eq!(latest.keys.len(), latest.lost.len() + latest.newest.len());
                assert_eq!(latest.lost.len(), latest.lost_order.len());
            }
            // One that leaves has not to be told.
            for key in 0..KEYS {
                let entry = Entry::new(Arc::new(key), members.len(), std::iter::empty());
                events.add(&ConflationKey::new(key), entry, &mut dropped);
            }
            for (reader, ..) in &members {
                events.leave(reader, None, &mut dropped);
            }
            let Kept::ByKey(latest) = &events.kept else {
                unreachable!()
            };
            let left = [latest.keys.len(), latest.lost.len(), latest.newest.len()];
            assert_eq!(left, [0; 3]);
        }
    }
}
