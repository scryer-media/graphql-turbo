// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The events of one topic, and how far each of its subscribers is.
//!
//! Nothing in here depends on the type of the events.

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, VecDeque},
    hash::{Hash, Hasher},
    mem::take,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll, Waker},
};

use super::{
    Lag,
    resolution::{self, Spawner, Wait, Work},
};
use crate::{
    Data, Error, ErrorCode, Name, budget::connection::Connection,
    document_cache::OperationIdentity, hash::HashMap, runtime::Timer, subscription::Payload,
};

/// An event, without its type.
pub(crate) type AnyEvent = Arc<dyn Any + Send + Sync>;

/// What an event comes to for a group.
type Resolution = resolution::Resolution<Payload>;

/// Resolves the events of a group.
pub(crate) trait Resolve: Send + Sync {
    /// Runs nothing yet, as the topic is locked.
    fn start(self: Arc<Self>, event: AnyEvent) -> Work<Payload>;
}

/// The value that says who may have an answer together.
pub(crate) trait ScopeValue: Any + Send + Sync {
    fn is_same(&self, other: &dyn ScopeValue) -> bool;
    fn hash_to(&self, state: &mut dyn Hasher);
    fn put_into(&self, data: &mut Data);
}

impl<S: Clone + Eq + Hash + Any + Send + Sync> ScopeValue for S {
    fn is_same(&self, other: &dyn ScopeValue) -> bool {
        let other: &dyn Any = other;
        other.downcast_ref::<S>() == Some(self)
    }

    fn hash_to(&self, mut state: &mut dyn Hasher) {
        self.hash(&mut state);
    }

    fn put_into(&self, data: &mut Data) {
        data.insert(self.clone());
    }
}

/// Makes the data of a resolution, for the scopes of one type.
pub(crate) type DataFactory = Arc<dyn Fn(&dyn ScopeValue) -> Data + Send + Sync>;

/// What a topic keeps to.
#[derive(Clone)]
pub(super) struct Settings {
    pub(super) capacity: usize,
    pub(super) lag: Lag,
    pub(super) max_groups: usize,
    pub(super) factories: Arc<HashMap<TypeId, DataFactory>>,
    pub(super) spawner: Spawner,
    #[expect(dead_code, reason = "nothing in a hub waits for a time yet")]
    pub(super) timer: Arc<dyn Timer>,
}

/// What subscribers have in common that get the same bytes.
pub(crate) struct GroupKey {
    pub(crate) scope: Arc<dyn ScopeValue>,
    /// The resolver of the group keeps the document of the operation.
    pub(crate) operation: OperationIdentity,
    /// Where the limits are, which the resolver of the group keeps too.
    pub(crate) limits: usize,
    /// The name of the field in the response.
    pub(crate) key: Name,
    /// The variables of the operation, as text.
    pub(crate) variables: String,
    /// Whether the values were not checked by all of the rules.
    pub(crate) is_unchecked: bool,
}

impl PartialEq for GroupKey {
    fn eq(&self, other: &Self) -> bool {
        // Destructured, so that nothing new is left out.
        let Self {
            scope,
            operation,
            limits,
            key,
            variables,
            is_unchecked,
        } = self;
        *operation == other.operation
            && *limits == other.limits
            && *is_unchecked == other.is_unchecked
            && *key == other.key
            && *variables == other.variables
            && scope.is_same(&*other.scope)
    }
}

impl Eq for GroupKey {}

impl Hash for GroupKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.operation.hash(state);
        self.key.hash(state);
        self.variables.hash(state);
        self.scope.hash_to(state);
    }
}

/// An event for as long as someone has not taken it.
struct Entry {
    event: AnyEvent,
    /// How many members have yet to take it.
    left: usize,
    /// By the numbers of the groups. A group is here while members of it have yet to take
    /// the event.
    slots: Vec<Slot>,
}

struct Slot {
    group: u64,
    left: usize,
    resolution: Option<Arc<Resolution>>,
}

impl Entry {
    /// Counts one more member of a group.
    fn add(&mut self, group: u64) {
        match self.slots.binary_search_by_key(&group, |slot| slot.group) {
            Ok(at) => self.slots[at].left += 1,
            Err(at) => self.slots.insert(
                at,
                Slot {
                    group,
                    left: 1,
                    resolution: None,
                },
            ),
        }
    }

    /// Counts one less, and gives what the group came to if that was the last.
    fn remove(&mut self, group: u64) -> Option<Arc<Resolution>> {
        let slots = &mut self.slots;
        let at = slots.binary_search_by_key(&group, |slot| slot.group).ok()?;
        slots[at].left -= 1;
        if slots[at].left == 0 {
            return slots.remove(at).resolution;
        }
        None
    }

    /// What it comes to for a group, which starts with the first member that asks. `None` if
    /// that is of a connection which already has an event resolved for a group.
    fn resolution(
        &mut self,
        group: u64,
        resolver: &Arc<dyn Resolve>,
        spawner: &Spawner,
        connection: Option<&Arc<Connection>>,
    ) -> Option<Arc<Resolution>> {
        let slots = &mut self.slots;
        let at = slots.binary_search_by_key(&group, |slot| slot.group).ok()?;
        let slot = &mut slots[at].resolution;
        if let Some(started) = slot {
            return Some(started.clone());
        }
        let resolves = match connection {
            Some(connection) => Some(connection.resolve_shared()?),
            None => None,
        };
        let work = resolver.clone().start(self.event.clone());
        let work = Box::pin(async move {
            let _resolves = resolves;
            work.await
        });
        Some(slot.insert(Resolution::new(work, spawner.clone())).clone())
    }
}

struct Group {
    key: Arc<GroupKey>,
    members: usize,
    resolver: Arc<dyn Resolve>,
}

/// How far a member is.
struct Place {
    /// The number of the event that it takes next.
    next: u64,
    group: Option<u64>,
    waker: Option<Waker>,
}

#[derive(Default)]
struct State {
    /// The number of the first entry.
    first: u64,
    entries: VecDeque<Entry>,
    /// By the numbers of the members. It is as long as there were members at once, until all
    /// of them are gone.
    places: Vec<Option<Place>>,
    /// Where there is a `None`.
    free: Vec<usize>,
    members: usize,
    /// The last number of a group.
    last_group: u64,
    groups: BTreeMap<u64, Group>,
    by_key: HashMap<Arc<GroupKey>, u64>,
    /// Nothing is sent any more.
    is_closed: bool,
}

/// What is dropped once the topic is not locked, as it may be code of the application that
/// uses the topic.
#[derive(Default)]
struct Dropped {
    _entries: Vec<Entry>,
    _resolutions: Vec<Arc<Resolution>>,
    _group: Option<Group>,
    _waker: Option<Waker>,
}

impl State {
    /// The number of the next event.
    fn end(&self) -> u64 {
        self.first + self.entries.len() as u64
    }

    /// Where an event is in the list.
    fn at(&self, number: u64) -> usize {
        // There are not more entries than the capacity, which is a `usize`.
        number.saturating_sub(self.first) as usize
    }

    /// Lets go of the events that all members have taken. These are the first ones.
    fn drain(&mut self, dropped: &mut Vec<Entry>) {
        while self.entries.front().is_some_and(|entry| entry.left == 0) {
            dropped.extend(self.entries.pop_front());
            self.first += 1;
        }
        if self.entries.is_empty() {
            self.entries = VecDeque::new();
        }
    }

    fn take_wakers(&mut self) -> Vec<Waker> {
        let places = self.places.iter_mut().flatten();
        places.filter_map(|place| place.waker.take()).collect()
    }
}

/// The events of a hub, or of one key, and who gets them.
pub(crate) struct Topic {
    state: Mutex<State>,
    settings: Settings,
    /// Told when the last member is gone.
    on_empty: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Topic {
    pub(super) fn new(settings: Settings, on_empty: Option<Box<dyn Fn() + Send + Sync>>) -> Self {
        Self {
            state: Mutex::default(),
            settings,
            on_empty,
        }
    }

    /// The state is whole wherever something else could panic.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_empty(&self) -> bool {
        self.state().members == 0
    }

    /// Sends what `take` gives, which is asked only if there is a member. Says how many get
    /// it, or `None` if nothing is sent any more.
    pub(super) fn send(&self, take: &mut dyn FnMut() -> Option<AnyEvent>) -> Option<usize> {
        let mut dropped = Dropped::default();
        let mut state = self.state();
        if state.is_closed {
            return None;
        }
        let members = state.members;
        if members == 0 {
            return Some(0);
        }
        let event = take()?;
        if state.entries.len() >= self.settings.capacity {
            dropped._entries.extend(state.entries.pop_front());
            state.first += 1;
        }
        // In the order of their numbers.
        let groups = state.groups.iter();
        let slots = groups.map(|(group, it)| Slot {
            group: *group,
            left: it.members,
            resolution: None,
        });
        let entry = Entry {
            event,
            left: state.members,
            slots: slots.collect(),
        };
        state.entries.push_back(entry);
        let wakers = state.take_wakers();
        drop(state);
        wakers.into_iter().for_each(Waker::wake);
        Some(members)
    }

    /// Ends the streams of all members once they have what was sent so far.
    pub(super) fn close(&self) {
        let mut state = self.state();
        state.is_closed = true;
        let wakers = state.take_wakers();
        drop(state);
        wakers.into_iter().for_each(Waker::wake);
    }

    /// One more member, which gets what is sent from here on.
    pub(super) fn subscribe(self: Arc<Self>, scope: Arc<dyn ScopeValue>) -> Member {
        let mut state = self.state();
        if state.is_closed {
            return Member::failed(closed());
        }
        let place = Place {
            next: state.end(),
            group: None,
            waker: None,
        };
        state.members += 1;
        let number = match state.free.pop() {
            Some(number) => {
                state.places[number] = Some(place);
                number
            }
            None => {
                state.places.push(Some(place));
                state.places.len() - 1
            }
        };
        drop(state);
        Member(MemberState::In(Joined {
            topic: self,
            number,
            scope,
            connection: None,
        }))
    }
}

/// A subscriber, which leaves when it is dropped.
///
/// To wait for an event is cancel-safe: one is taken only when it is returned.
pub(crate) struct Member(MemberState);

enum MemberState {
    In(Joined),
    /// It gets this error.
    Failed(Option<Error>),
}

struct Joined {
    topic: Arc<Topic>,
    number: usize,
    scope: Arc<dyn ScopeValue>,
    /// The WebSocket connection it is of, if any.
    connection: Option<Arc<Connection>>,
}

/// What a member gets.
pub(crate) enum Next {
    Event(Taken),
    /// The last one.
    Failed(Error),
}

pub(crate) struct Taken {
    pub(crate) event: AnyEvent,
    /// For a member of a group. `None` if it is to resolve the event itself.
    pub(crate) resolution: Option<Wait<Payload>>,
}

impl Member {
    /// One that only gets an error.
    pub(super) const fn failed(err: Error) -> Self {
        Self(MemberState::Failed(Some(err)))
    }

    /// The error of one that gets nothing else.
    pub(crate) fn take_failure(&mut self) -> Option<Error> {
        match &mut self.0 {
            MemberState::Failed(err) => err.take(),
            MemberState::In(_) => None,
        }
    }

    pub(crate) fn scope(&self) -> Option<&Arc<dyn ScopeValue>> {
        match &self.0 {
            MemberState::In(joined) => Some(&joined.scope),
            MemberState::Failed(_) => None,
        }
    }

    /// The data that a resolution has beside that of the schema, or `None` if it is only
    /// the scope.
    pub(crate) fn data_factory(&self) -> Option<DataFactory> {
        let MemberState::In(Joined { topic, scope, .. }) = &self.0 else {
            return None;
        };
        let scope: &dyn Any = &**scope;
        topic.settings.factories.get(&scope.type_id()).cloned()
    }

    /// Says which WebSocket connection it is of.
    pub(crate) fn set_connection(&mut self, connection: &Arc<Connection>) {
        if let MemberState::In(joined) = &mut self.0 {
            joined.connection = Some(connection.clone());
        }
    }

    /// Makes it one of the group with this key, whose first member makes the resolver.
    /// It is in none if there are too many.
    pub(crate) fn join(&self, key: GroupKey, resolver: impl FnOnce() -> Arc<dyn Resolve>) {
        let MemberState::In(Joined { topic, number, .. }) = &self.0 else {
            return;
        };
        let mut state = topic.state();
        let state = &mut *state;
        let Some(Some(place)) = state.places.get_mut(*number) else {
            return;
        };
        let id = match state.by_key.get(&key) {
            Some(id) => *id,
            None if state.groups.len() >= topic.settings.max_groups => return,
            None => {
                let (id, key) = (state.last_group + 1, Arc::new(key));
                let group = Group {
                    key: key.clone(),
                    members: 0,
                    resolver: resolver(),
                };
                state.last_group = id;
                state.groups.insert(id, group);
                state.by_key.insert(key, id);
                id
            }
        };
        if let Some(group) = state.groups.get_mut(&id) {
            group.members += 1;
        }
        place.group = Some(id);
        // Those that were sent since it subscribed.
        let missed = place.next.saturating_sub(state.first) as usize;
        for entry in state.entries.iter_mut().skip(missed) {
            entry.add(id);
        }
    }

    /// The next event. `None` once nothing is sent any more.
    pub(crate) fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Next>> {
        let joined = match &mut self.0 {
            MemberState::In(joined) => joined,
            MemberState::Failed(err) => return Poll::Ready(err.take().map(Next::Failed)),
        };
        let next = joined.poll_next(cx);
        if matches!(next, Poll::Ready(None | Some(Next::Failed(_)))) {
            self.0 = MemberState::Failed(None);
        }
        next
    }
}

impl Joined {
    fn poll_next(&self, cx: &mut Context<'_>) -> Poll<Option<Next>> {
        let mut dropped = Dropped::default();
        let mut state = self.topic.state();
        let state = &mut *state;
        let end = state.end();
        let Some(Some(place)) = state.places.get_mut(self.number) else {
            return Poll::Ready(None);
        };
        if place.next < state.first {
            match self.topic.settings.lag {
                Lag::Skip => place.next = state.first,
                Lag::End => return Poll::Ready(Some(Next::Failed(lagged()))),
            }
        }
        if place.next >= end {
            if state.is_closed {
                return Poll::Ready(None);
            }
            let waits = place.waker.as_ref();
            if !waits.is_some_and(|waker| waker.will_wake(cx.waker())) {
                dropped._waker = place.waker.replace(cx.waker().clone());
            }
            return Poll::Pending;
        }
        let at = place.next.saturating_sub(state.first) as usize;
        let Some(entry) = state.entries.get_mut(at) else {
            return Poll::Ready(None);
        };
        let group = place
            .group
            .and_then(|id| Some((id, state.groups.get(&id)?)));
        let resolution = group.and_then(|(id, group)| {
            let spawner = &self.topic.settings.spawner;
            let connection = self.connection.as_ref();
            let resolution = entry.resolution(id, &group.resolver, spawner, connection);
            dropped._resolutions.extend(entry.remove(id));
            resolution.map(Resolution::wait)
        });
        place.next += 1;
        entry.left -= 1;
        let event = entry.event.clone();
        state.drain(&mut dropped._entries);
        Poll::Ready(Some(Next::Event(Taken { event, resolution })))
    }
}

fn closed() -> Error {
    Error::coded(
        ErrorCode::SubscriptionClosed,
        "There are no more events for this subscription.",
    )
}

fn lagged() -> Error {
    Error::coded(
        ErrorCode::SubscriptionLagged,
        "The subscription is too far behind, and has ended.",
    )
}

impl Drop for Joined {
    fn drop(&mut self) {
        let mut dropped = Dropped::default();
        let is_empty = {
            let mut state = self.topic.state();
            let state = &mut *state;
            let Some(place) = state.places.get_mut(self.number).and_then(Option::take) else {
                return;
            };
            state.members -= 1;
            state.free.push(self.number);
            let at = state.at(place.next);
            for entry in state.entries.iter_mut().skip(at) {
                entry.left -= 1;
                if let Some(id) = place.group {
                    dropped._resolutions.extend(entry.remove(id));
                }
            }
            state.drain(&mut dropped._entries);
            if let Some(id) = place.group
                && let Some(group) = state.groups.get_mut(&id)
            {
                group.members -= 1;
                if group.members == 0 {
                    let group = state.groups.remove(&id);
                    if let Some(group) = &group {
                        state.by_key.remove(&group.key);
                    }
                    dropped._group = group;
                }
            }
            if state.members == 0 {
                state.places = Vec::new();
                state.free = Vec::new();
                state.by_key = HashMap::default();
            }
            state.members == 0
        };
        drop(dropped);
        if is_empty && let Some(on_empty) = &self.topic.on_empty {
            on_empty();
        }
    }
}

/// The topics of a [`SharedTopics`](super::SharedTopics). There is one for a key while it has
/// members.
pub(super) struct Topics<K> {
    /// Locked before a topic is.
    all: Mutex<AllTopics<K>>,
    settings: Settings,
    max_topics: usize,
}

struct AllTopics<K> {
    by_key: HashMap<K, Arc<Topic>>,
    /// Nothing is sent any more.
    is_closed: bool,
}

/// All of the topics are closed.
pub(super) struct Closed;

impl<K> Topics<K> {
    pub(super) fn new(settings: Settings, max_topics: usize) -> Self {
        Self {
            all: Mutex::new(AllTopics {
                by_key: HashMap::default(),
                is_closed: false,
            }),
            settings,
            max_topics,
        }
    }

    fn all(&self) -> MutexGuard<'_, AllTopics<K>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the streams of all topics, and lets go of them. There are none after this.
    pub(super) fn close(&self) {
        let topics = {
            let mut all = self.all();
            all.is_closed = true;
            take(&mut all.by_key)
        };
        topics.values().for_each(|topic| topic.close());
    }
}

impl<K: Clone + Eq + Hash + Send + Sync + 'static> Topics<K> {
    pub(super) fn get(&self, key: &K) -> Result<Option<Arc<Topic>>, Closed> {
        let all = self.all();
        match all.is_closed {
            true => Err(Closed),
            false => Ok(all.by_key.get(key).cloned()),
        }
    }

    /// Ends the streams of one topic. Whoever subscribes to its key next has a new one.
    /// Returns whether there was one.
    pub(super) fn close_topic(&self, key: &K) -> bool {
        let removed = self.all().by_key.remove_entry(key);
        if let Some((_, topic)) = &removed {
            topic.close();
        }
        removed.is_some()
    }

    pub(super) fn subscribe(self: &Arc<Self>, key: &K, scope: Arc<dyn ScopeValue>) -> Member {
        let mut all = self.all();
        if all.is_closed {
            return Member::failed(closed());
        }
        let by_key = &mut all.by_key;
        if let Some(topic) = by_key.get(key) {
            // It stays, as nobody takes it out while this is locked.
            return topic.clone().subscribe(scope);
        }
        if by_key.len() >= self.max_topics {
            return Member::failed(Error::coded(
                ErrorCode::TooManySubscriptionTopics,
                "There are subscriptions to too many topics. Try again later.",
            ));
        }
        let (topics, own) = (Arc::downgrade(self), key.clone());
        let on_empty = move || Self::remove(&topics, &own);
        let topic = Arc::new(Topic::new(self.settings.clone(), Some(Box::new(on_empty))));
        by_key.insert(key.clone(), topic.clone());
        topic.subscribe(scope)
    }

    /// Takes out the topic of a key, unless someone subscribed meanwhile.
    fn remove(topics: &Weak<Self>, key: &K) {
        let Some(topics) = topics.upgrade() else {
            return;
        };
        let mut all = topics.all();
        let by_key = &mut all.by_key;
        let is_empty = by_key.get(key).is_some_and(|topic| topic.is_empty());
        let removed = is_empty.then(|| by_key.remove_entry(key));
        // It has room for as many as there ever were.
        if by_key.is_empty() {
            *by_key = HashMap::default();
        }
        drop(all);
        // The key may be code of the application.
        drop(removed);
    }
}
