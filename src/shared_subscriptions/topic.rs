// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The events of one topic, and how far each of its subscribers is.
//!
//! Nothing in here depends on the type of the events.

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, VecDeque, hash_map},
    hash::{BuildHasher, Hash, Hasher},
    mem::take,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

use super::{
    Lag,
    resolution::{self, Spawner, Wait, Work},
};
use crate::{
    Data, Error, ErrorCode, Name,
    budget::connection::Connection,
    document_cache::OperationIdentity,
    hash::{HashMap, HashState},
    runtime::Timer,
    subscription::Payload,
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
    /// Of the answers that are kept with the events.
    pub(super) max_bytes: usize,
    /// In a scope.
    pub(super) max_groups: usize,
    /// That have groups.
    pub(super) max_scopes: usize,
    pub(super) counts: Arc<Counts>,
    /// Of the keys of the groups.
    pub(super) hashes: HashState,
    pub(super) factories: Arc<HashMap<TypeId, DataFactory>>,
    pub(super) spawner: Spawner,
    #[expect(dead_code, reason = "nothing in a hub waits for a time yet")]
    pub(super) timer: Arc<dyn Timer>,
}

/// How much a hub has, in all of its topics.
#[derive(Default)]
pub(super) struct Counts {
    /// With members.
    pub(super) topics: AtomicUsize,
    pub(super) groups: AtomicUsize,
    pub(super) members: AtomicUsize,
    /// Those of the members that are in no group.
    pub(super) alone: AtomicUsize,
    /// The events that members did not get, for each of them.
    pub(super) lagged: AtomicU64,
}

fn add(count: &AtomicUsize) {
    count.fetch_add(1, Ordering::Relaxed);
}

fn subtract(count: &AtomicUsize) {
    count.fetch_sub(1, Ordering::Relaxed);
}

impl Settings {
    /// How many groups of a topic one connection can make, so that it leaves some to others.
    const fn max_groups_of_one(&self) -> usize {
        self.max_groups.div_ceil(8)
    }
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

/// A key with its hash, as the variables may be long.
struct HashedKey {
    hash: u64,
    key: GroupKey,
}

impl PartialEq for HashedKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.key == other.key
    }
}

impl Eq for HashedKey {}

impl Hash for HashedKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

/// The scope of a key.
struct ScopeOf(Arc<HashedKey>);

impl PartialEq for ScopeOf {
    fn eq(&self, other: &Self) -> bool {
        self.0.key.scope.is_same(&*other.0.key.scope)
    }
}

impl Eq for ScopeOf {}

impl Hash for ScopeOf {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.key.scope.hash_to(state);
    }
}

/// An event for as long as someone has not taken it.
struct Entry {
    event: AnyEvent,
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
                    bytes: 0,
                },
            ),
        }
    }

    /// Counts one less, and gives what the group came to if that was the last. `kept` is how
    /// long the answers of the topic are.
    fn remove(&mut self, group: u64, kept: &mut usize) -> Option<Arc<Resolution>> {
        let slots = &mut self.slots;
        let at = slots.binary_search_by_key(&group, |slot| slot.group).ok()?;
        let slot = &mut slots[at];
        slot.left = slot.left.saturating_sub(1);
        if slot.left > 0 {
            return None;
        }
        let bytes = take(&mut slot.bytes);
        self.bytes -= bytes;
        *kept -= bytes;
        slot.resolution.take()
    }

    /// What it comes to for a group, which starts with the first member that asks. `None` if
    /// that is of a connection which already has an event resolved for a group.
    fn resolution(
        &mut self,
        group: u64,
        resolver: &Arc<dyn Resolve>,
        spawner: &Spawner,
        connection: Option<&Arc<Connection>>,
        kept: impl FnOnce(usize) + Send + 'static,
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
            let payload = work.await?;
            kept(payload.bytes());
            Some(payload)
        });
        Some(slot.insert(Resolution::new(work, spawner.clone())).clone())
    }
}

struct Group {
    key: Arc<HashedKey>,
    members: usize,
    resolver: Arc<dyn Resolve>,
    /// The connection of the member that made it, whose address stays its own with this.
    maker: Option<Arc<Connection>>,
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
    /// How long the answers are that are kept with them.
    bytes: usize,
    /// By the numbers of the members. It is as long as there were members at once, until all
    /// of them are gone.
    places: Vec<Option<Place>>,
    /// Where there is a `None`.
    free: Vec<usize>,
    members: usize,
    /// The last number of a group.
    last_group: u64,
    groups: BTreeMap<u64, Group>,
    by_key: HashMap<Arc<HashedKey>, u64>,
    /// How many groups there are of a scope.
    scopes: HashMap<ScopeOf, usize>,
    /// How many groups there are that a connection made, by its address.
    makers: HashMap<usize, usize>,
    /// Another one each time that a group comes or goes.
    version: u64,
    /// Of the connection that made the topic.
    charge: Option<Charge>,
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
    _scope: Option<ScopeOf>,
    _charge: Option<Charge>,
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

    /// Lets go of the oldest event, also if someone has yet to take it.
    fn drop_first(&mut self, dropped: &mut Vec<Entry>) {
        if let Some(entry) = self.entries.pop_front() {
            self.first += 1;
            self.bytes -= entry.bytes;
            dropped.push(entry);
        }
    }

    /// Lets go of the events that all members have taken. These are the first ones.
    fn drain(&mut self, dropped: &mut Vec<Entry>) {
        while self.entries.front().is_some_and(|entry| entry.left == 0) {
            self.drop_first(dropped);
        }
        if self.entries.is_empty() {
            self.entries = VecDeque::new();
        }
    }

    /// Makes a member that is in no group one of the group with this key, and the group if
    /// there is none. `false` if there are too many of them.
    fn join(
        &mut self,
        settings: &Settings,
        joined: &Joined,
        key: &Arc<HashedKey>,
        resolver: &mut dyn FnMut() -> Arc<dyn Resolve>,
    ) -> bool {
        let Some(Some(place)) = self.places.get_mut(joined.number) else {
            return false;
        };
        let id = match self.by_key.get(key) {
            Some(id) => *id,
            None => {
                let maker = joined.connection.as_ref();
                let address = |maker: &Arc<Connection>| Arc::as_ptr(maker).addr();
                let made = maker.and_then(|maker| self.makers.get(&address(maker)));
                if made.is_some_and(|made| *made >= settings.max_groups_of_one()) {
                    return false;
                }
                let scope = ScopeOf(key.clone());
                let of_scope = self.scopes.get(&scope).copied().unwrap_or_default();
                let is_new = of_scope == 0;
                if of_scope >= settings.max_groups
                    || (is_new && self.scopes.len() >= settings.max_scopes)
                {
                    return false;
                }
                *self.scopes.entry(scope).or_default() += 1;
                if let Some(maker) = maker {
                    *self.makers.entry(address(maker)).or_default() += 1;
                }
                let group = Group {
                    key: key.clone(),
                    members: 0,
                    resolver: resolver(),
                    maker: maker.cloned(),
                };
                self.last_group += 1;
                self.version += 1;
                self.groups.insert(self.last_group, group);
                self.by_key.insert(key.clone(), self.last_group);
                add(&settings.counts.groups);
                self.last_group
            }
        };
        if let Some(group) = self.groups.get_mut(&id) {
            group.members += 1;
        }
        place.group = Some(id);
        subtract(&settings.counts.alone);
        // Those that it has yet to take.
        let taken = place.next.saturating_sub(self.first) as usize;
        for entry in self.entries.iter_mut().skip(taken) {
            entry.add(id);
        }
        true
    }

    /// A member leaves its group, which goes with the last one.
    fn leave(&mut self, settings: &Settings, id: u64, dropped: &mut Dropped) {
        let Some(group) = self.groups.get_mut(&id) else {
            return;
        };
        group.members -= 1;
        if group.members > 0 {
            return;
        }
        let Some(group) = self.groups.remove(&id) else {
            return;
        };
        self.version += 1;
        subtract(&settings.counts.groups);
        self.by_key.remove(&group.key);
        if let hash_map::Entry::Occupied(mut groups) = self.scopes.entry(ScopeOf(group.key.clone()))
        {
            *groups.get_mut() -= 1;
            if *groups.get() == 0 {
                dropped._scope = Some(groups.remove_entry().0);
            }
        }
        if let Some(maker) = &group.maker
            && let hash_map::Entry::Occupied(mut made) =
                self.makers.entry(Arc::as_ptr(maker).addr())
        {
            *made.get_mut() -= 1;
            if *made.get() == 0 {
                made.remove();
            }
        }
        dropped._group = Some(group);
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
    /// For one of several topics.
    among: Option<Among>,
}

/// What a topic is among.
pub(super) struct Among {
    /// Told when the last member is gone.
    on_empty: Box<dyn Fn() + Send + Sync>,
    makers: Arc<Makers>,
}

/// How many topics each connection made that are still there.
struct Makers {
    /// By the address of the connection.
    topics: Mutex<HashMap<usize, usize>>,
    max: usize,
}

/// A topic that a connection made. It keeps the address of the connection from being that of
/// another one.
struct Charge {
    makers: Arc<Makers>,
    connection: Arc<Connection>,
}

impl Makers {
    fn topics(&self) -> MutexGuard<'_, HashMap<usize, usize>> {
        self.topics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if it made too many.
    fn charge(self: &Arc<Self>, connection: &Arc<Connection>) -> Option<Charge> {
        let mut topics = self.topics();
        let made = topics.entry(Arc::as_ptr(connection).addr()).or_default();
        if *made >= self.max {
            return None;
        }
        *made += 1;
        Some(Charge {
            makers: self.clone(),
            connection: connection.clone(),
        })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut topics = self.makers.topics();
        let address = Arc::as_ptr(&self.connection).addr();
        if let hash_map::Entry::Occupied(mut made) = topics.entry(address) {
            *made.get_mut() -= 1;
            if *made.get() == 0 {
                made.remove();
            }
        }
        if topics.is_empty() {
            *topics = HashMap::default();
        }
    }
}

impl Topic {
    pub(super) fn new(settings: Settings, among: Option<Among>) -> Self {
        Self {
            state: Mutex::default(),
            settings,
            among,
        }
    }

    pub(super) fn counts(&self) -> &Counts {
        &self.settings.counts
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
            state.drop_first(&mut dropped._entries);
        }
        // In the order of their numbers.
        let groups = state.groups.iter();
        let slots = groups.map(|(group, it)| Slot {
            group: *group,
            left: it.members,
            resolution: None,
            bytes: 0,
        });
        let entry = Entry {
            event,
            left: state.members,
            slots: slots.collect(),
            bytes: 0,
        };
        state.entries.push_back(entry);
        let wakers = state.take_wakers();
        drop(state);
        wakers.into_iter().for_each(Waker::wake);
        Some(members)
    }

    /// Counts the answer of a group while members have yet to take it. If there are too many
    /// bytes, the oldest events go, but not the last one.
    fn keep(&self, number: u64, group: u64, bytes: usize) {
        let mut dropped = Dropped::default();
        let mut state = self.state();
        let state = &mut *state;
        if number < state.first {
            return;
        }
        let at = state.at(number);
        let Some(entry) = state.entries.get_mut(at) else {
            return;
        };
        let slots = &mut entry.slots;
        let Ok(at) = slots.binary_search_by_key(&group, |slot| slot.group) else {
            return;
        };
        if slots[at].left == 0 {
            return;
        }
        slots[at].bytes = bytes;
        entry.bytes += bytes;
        state.bytes += bytes;
        while state.bytes > self.settings.max_bytes && state.entries.len() > 1 {
            state.drop_first(&mut dropped._entries);
        }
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
        let counts = &self.settings.counts;
        if state.members == 1 {
            add(&counts.topics);
        }
        add(&counts.members);
        add(&counts.alone);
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
            wants: None,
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
    /// The group that it is in once there is room.
    wants: Option<Wants>,
}

struct Wants {
    key: Arc<HashedKey>,
    resolver: Arc<dyn Resolve>,
    /// The version of the groups in which there was none.
    seen: u64,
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

    /// Says which WebSocket connection it is of. Fails if that made too many of the topics.
    pub(crate) fn set_connection(&mut self, connection: &Arc<Connection>) -> Result<(), Error> {
        let MemberState::In(joined) = &mut self.0 else {
            return Ok(());
        };
        joined.connection = Some(connection.clone());
        if let Some(among) = &joined.topic.among {
            let mut state = joined.topic.state();
            if state.charge.is_none() {
                let charge = among.makers.charge(connection);
                state.charge = Some(charge.ok_or_else(too_many_topics)?);
            }
        }
        Ok(())
    }

    /// Makes it one of the group with this key, whose first member makes the resolver.
    /// If there are too many, it tries again before each event.
    pub(crate) fn join(&mut self, key: GroupKey, mut resolver: impl FnMut() -> Arc<dyn Resolve>) {
        let MemberState::In(joined) = &mut self.0 else {
            return;
        };
        let settings = &joined.topic.settings;
        let hash = settings.hashes.hash_one(&key);
        let key = Arc::new(HashedKey { hash, key });
        let seen = {
            let mut state = joined.topic.state();
            if state.join(settings, joined, &key, &mut resolver) {
                return;
            }
            state.version
        };
        if settings.max_groups > 0 {
            joined.wants = Some(Wants {
                key,
                resolver: resolver(),
                seen,
            });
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
    /// Looks once more for a group, before the member takes an event.
    fn join_again(&mut self) -> Option<Wants> {
        let mut wants = self.wants.take()?;
        let mut state = self.topic.state();
        let resolver = &wants.resolver;
        let is_new = state.version != wants.seen;
        let mut resolver = || resolver.clone();
        if is_new && state.join(&self.topic.settings, self, &wants.key, &mut resolver) {
            drop(state);
            return Some(wants);
        }
        wants.seen = state.version;
        drop(state);
        self.wants = Some(wants);
        None
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Next>> {
        drop(self.join_again());
        let mut dropped = Dropped::default();
        let mut state = self.topic.state();
        let state = &mut *state;
        let end = state.end();
        let Some(Some(place)) = state.places.get_mut(self.number) else {
            return Poll::Ready(None);
        };
        if place.next < state.first {
            let lagged = &self.topic.settings.counts.lagged;
            lagged.fetch_add(state.first - place.next, Ordering::Relaxed);
            match self.topic.settings.lag {
                Lag::Skip => place.next = state.first,
                Lag::End => return Poll::Ready(Some(Next::Failed(too_far_behind()))),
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
            let (topic, number) = (Arc::downgrade(&self.topic), place.next);
            let kept = move |bytes| {
                if let Some(topic) = topic.upgrade() {
                    topic.keep(number, id, bytes);
                }
            };
            let resolution = entry.resolution(id, &group.resolver, spawner, connection, kept);
            dropped
                ._resolutions
                .extend(entry.remove(id, &mut state.bytes));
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

fn too_many_topics() -> Error {
    Error::coded(
        ErrorCode::TooManySubscriptionTopics,
        "There are subscriptions to too many topics. Try again later.",
    )
}

fn too_far_behind() -> Error {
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
                    dropped
                        ._resolutions
                        .extend(entry.remove(id, &mut state.bytes));
                }
            }
            state.drain(&mut dropped._entries);
            let settings = &self.topic.settings;
            subtract(&settings.counts.members);
            match place.group {
                Some(id) => state.leave(settings, id, &mut dropped),
                None => subtract(&settings.counts.alone),
            }
            if state.members == 0 {
                subtract(&settings.counts.topics);
                dropped._charge = state.charge.take();
                state.scopes = HashMap::default();
                state.makers = HashMap::default();
                state.places = Vec::new();
                state.free = Vec::new();
                state.by_key = HashMap::default();
            }
            state.members == 0
        };
        drop(dropped);
        if is_empty && let Some(among) = &self.topic.among {
            (among.on_empty)();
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
    makers: Arc<Makers>,
}

struct AllTopics<K> {
    by_key: HashMap<K, Arc<Topic>>,
    /// Nothing is sent any more.
    is_closed: bool,
}

/// All of the topics are closed.
pub(super) struct Closed;

impl<K> Topics<K> {
    pub(super) fn counts(&self) -> &Counts {
        &self.settings.counts
    }

    pub(super) fn new(settings: Settings, max_topics: usize) -> Self {
        Self {
            all: Mutex::new(AllTopics {
                by_key: HashMap::default(),
                is_closed: false,
            }),
            settings,
            max_topics,
            makers: Arc::new(Makers {
                topics: Mutex::default(),
                max: max_topics.div_ceil(32).max(16),
            }),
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
            return Member::failed(too_many_topics());
        }
        let (topics, own) = (Arc::downgrade(self), key.clone());
        let among = Among {
            on_empty: Box::new(move || Self::remove(&topics, &own)),
            makers: self.makers.clone(),
        };
        let topic = Arc::new(Topic::new(self.settings.clone(), Some(among)));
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
