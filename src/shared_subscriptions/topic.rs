// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One topic: its subscribers, their groups, and what is sent to them.
//!
//! Nothing in here depends on the type of the events.

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, hash_map},
    hash::{BuildHasher, Hash, Hasher},
    mem::take,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use super::{
    Lag,
    answers::{Answers, Budget, Share},
    clients::{Charge, Client, Clients},
    delivery::{Answer as _, Distinct, Mode},
    drive::{Drive, Pacing, Wake},
    events::{Dropped, Entry, Events, Gap, Outcome, Reader},
    pace::{ConflationKey, Due, KeyOf, Paced, SkipCause, Skipped},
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
pub(super) type Resolution = resolution::Resolution<Payload>;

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
    pub(super) mode: Mode,
    /// Between two events of a key.
    pub(super) min_interval: Option<Duration>,
    /// The newest events are kept for those who come later.
    pub(super) replay: bool,
    /// A subscriber is not sent the same answer again.
    pub(super) distinct: bool,
    /// The answers say how many events were not sent.
    pub(super) notice: bool,
    /// Of the answers that are kept with the events.
    pub(super) max_bytes: usize,
    /// For these and what subscribers remember, in all topics.
    pub(super) budget: Arc<Budget>,
    /// In a scope.
    pub(super) max_groups: usize,
    /// That have groups.
    pub(super) max_scopes: usize,
    pub(super) counts: Arc<Counts>,
    /// Of the keys of the groups.
    pub(super) hashes: HashState,
    pub(super) factories: Arc<HashMap<TypeId, DataFactory>>,
    pub(super) spawner: Spawner,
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
    /// The events that were no longer kept for members, for each of them.
    pub(super) lagged: AtomicU64,
    /// Those that a newer one replaced, for each of the members.
    pub(super) conflated: AtomicU64,
    /// Those that were replaced while they were held, each once.
    pub(super) paced: AtomicU64,
}

fn add(count: &AtomicUsize) {
    count.fetch_add(1, Ordering::Relaxed);
}

fn subtract(count: &AtomicUsize) {
    count.fetch_sub(1, Ordering::Relaxed);
}

impl Settings {
    /// In how many groups of a topic a client may be to make another one, so that it leaves some
    /// to others.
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

/// Starts the work for a group, which the first member that asks does. `None` if that is of a
/// connection which already has an event resolved for a group.
fn start(
    resolver: &Arc<dyn Resolve>,
    event: AnyEvent,
    connection: Option<&Arc<Connection>>,
    spawner: &Spawner,
    keep: impl FnOnce() -> Keep,
) -> Option<Arc<Resolution>> {
    let resolves = match connection {
        Some(connection) => Some(connection.resolve_shared()?),
        None => None,
    };
    let work = resolver.clone().start(event);
    // Only now, as it locks the topic when it is dropped, which is locked here.
    let mut keep = keep();
    let work = Box::pin(async move {
        let _resolves = resolves;
        let payload = work.await?;
        keep.set(&payload);
        Some(payload)
    });
    Some(Resolution::new(work, spawner.clone()))
}

/// Tells the topic what the work came to, also if it panics or is dropped.
struct Keep {
    topic: Weak<Topic>,
    /// Of the event.
    number: u64,
    group: u64,
    outcome: Outcome,
}

impl Keep {
    /// A method, so that the work has all of it.
    fn set(&mut self, payload: &Payload) {
        self.outcome = Outcome {
            bytes: payload.bytes(),
            has_failed: payload.has_errors(),
        };
    }
}

impl Drop for Keep {
    fn drop(&mut self) {
        if let Some(topic) = self.topic.upgrade() {
            topic.keep(self.number, self.group, self.outcome);
        }
    }
}

struct Group {
    key: Arc<HashedKey>,
    members: usize,
    resolver: Arc<dyn Resolve>,
    /// How many of the members each client has.
    clients: HashMap<Client, usize>,
}

/// What a client has of a topic.
struct OfClient {
    members: usize,
    /// In how many it is.
    groups: usize,
    /// For one of several topics.
    _charge: Option<Charge>,
}

/// A member, as the others see it.
struct Place {
    group: Option<u64>,
    waker: Option<Waker>,
}

/// Whether anything can be sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    Open,
    Closed,
    /// It is not the topic of its key any more, as it had nothing that somebody could get.
    Gone,
}

struct State {
    life: Life,
    events: Events,
    /// What holds events back, if the hub has an interval.
    pacing: Option<Box<Pacing>>,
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
    clients: HashMap<Client, OfClient>,
    /// Another one each time that a group comes or goes.
    version: u64,
}

/// What is done once the topic is not locked. This may be code of the application that uses the
/// topic, which is so too for what is dropped.
#[derive(Default)]
pub(super) struct After {
    dropped: Dropped,
    group: Option<Group>,
    scope: Option<ScopeOf>,
    client: Option<(Client, OfClient)>,
    waker: Option<Waker>,
    /// Of the members.
    wakers: Vec<Waker>,
    /// Of the task that waits for the interval, which is woken.
    pub(super) drive: Option<Waker>,
    /// One of that task which it does not need any more.
    pub(super) drive_waker: Option<Waker>,
    /// There is to be such a task.
    pub(super) starts_drive: bool,
    /// The events are taken out of these.
    due: Vec<Due>,
    /// An event that another one replaced while it was held.
    pub(super) replaced: Option<AnyEvent>,
}

impl After {
    fn run(mut self, topic: &Arc<Topic>) {
        take(&mut self.wakers).into_iter().for_each(Waker::wake);
        if let Some(waker) = self.drive.take() {
            waker.wake();
        }
        if self.starts_drive {
            Drive::spawn(topic, &topic.settings.spawner, &topic.settings.timer);
        }
    }
}

impl State {
    fn new(settings: &Settings) -> Self {
        let mode = &settings.mode;
        let answers = Answers::new(settings.max_bytes, settings.budget.clone());
        let pacing = |interval| Box::new(Pacing::new(interval, mode.max_keys()));
        Self {
            life: Life::Open,
            events: Events::new(mode, settings.capacity, answers, settings.replay),
            pacing: settings.min_interval.map(pacing),
            places: Vec::new(),
            free: Vec::new(),
            members: 0,
            last_group: 0,
            groups: BTreeMap::new(),
            by_key: HashMap::default(),
            scopes: HashMap::default(),
            clients: HashMap::default(),
            version: 0,
        }
    }

    /// Gives an event to all members.
    fn fan_out(&mut self, key: &ConflationKey, event: AnyEvent, after: &mut After) {
        // In the order of their numbers.
        let groups = self.groups.iter();
        let groups = groups.map(|(group, it)| (*group, it.members));
        let entry = Entry::new(event, self.members, groups);
        self.events.add(key, entry, &mut after.dropped);
        if after.wakers.is_empty() {
            let places = self.places.iter_mut().flatten();
            after
                .wakers
                .extend(places.filter_map(|place| place.waker.take()));
        }
    }

    /// Gives the events that were held to all members.
    fn fan_out_due(&mut self, mut due: Due, after: &mut After) {
        for Paced { key, event } in take(&mut due.events) {
            self.fan_out(&key, event, after);
            after.dropped.keys.push(key);
        }
        after.due.push(due);
    }

    /// Sends an event, or holds it back.
    fn offer(
        &mut self,
        key: &ConflationKey,
        event: &mut dyn Unsent,
        now: Option<Instant>,
        after: &mut After,
    ) -> Result<(), Refused> {
        // First what is older.
        if let (Some(pacing), Some(now)) = (&mut self.pacing, now) {
            let due = pacing.due(now);
            self.fan_out_due(due, after);
        }
        let event = match &mut self.pacing {
            None => event.take(),
            Some(pacing) => pacing.offer(key, event, after)?,
        };
        if let Some(event) = event {
            self.fan_out(key, event, after);
        }
        Ok(())
    }

    /// Whether there is something for those who come later.
    fn has_events(&self) -> bool {
        self.events.has_any() || self.pacing.as_ref().is_some_and(|it| it.holds())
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
                let client = joined.client.as_ref();
                let client = client.and_then(|client| self.clients.get(client));
                if client.is_some_and(|it| it.groups >= settings.max_groups_of_one()) {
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
                let group = Group {
                    key: key.clone(),
                    members: 0,
                    resolver: resolver(),
                    clients: HashMap::default(),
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
            if let Some(client) = &joined.client {
                let members = group.clients.entry(client.clone()).or_default();
                *members += 1;
                if *members == 1
                    && let Some(of_client) = self.clients.get_mut(client)
                {
                    of_client.groups += 1;
                }
            }
        }
        place.group = Some(id);
        subtract(&settings.counts.alone);
        self.events.join(&joined.reader, id);
        true
    }

    /// One more member of a client. Fails if the client has its share of the topics and nobody
    /// else is in this one.
    fn come(&mut self, client: &Client, clients: Option<&Arc<Clients>>) -> Result<(), Error> {
        if let Some(of_client) = self.clients.get_mut(client) {
            of_client.members += 1;
            return Ok(());
        }
        let charge = clients.map(|clients| {
            let charge = clients.charge(client, self.members > 1);
            charge.ok_or_else(too_many_topics)
        });
        let of_client = OfClient {
            members: 1,
            groups: 0,
            _charge: charge.transpose()?,
        };
        self.clients.insert(client.clone(), of_client);
        Ok(())
    }

    /// A member of a client leaves the topic, after it left its group.
    fn go(&mut self, client: Client, after: &mut After) {
        if let hash_map::Entry::Occupied(mut of_client) = self.clients.entry(client) {
            of_client.get_mut().members -= 1;
            if of_client.get().members == 0 {
                after.client = Some(of_client.remove_entry());
            }
        }
    }

    /// A member leaves its group, which goes with the last one.
    fn leave(&mut self, settings: &Settings, joined: &Joined, id: u64, after: &mut After) {
        let Some(group) = self.groups.get_mut(&id) else {
            return;
        };
        group.members -= 1;
        if let Some(client) = &joined.client
            && let Some(members) = group.clients.get_mut(client)
        {
            *members -= 1;
            if *members == 0 {
                // The topic has another copy of it.
                group.clients.remove(client);
                if let Some(of_client) = self.clients.get_mut(client) {
                    of_client.groups -= 1;
                }
            }
        }
        if group.members > 0 {
            return;
        }
        let Some(group) = self.groups.remove(&id) else {
            return;
        };
        self.events.forget_group(id, &mut after.dropped);
        self.version += 1;
        subtract(&settings.counts.groups);
        self.by_key.remove(&group.key);
        if let hash_map::Entry::Occupied(mut groups) = self.scopes.entry(ScopeOf(group.key.clone()))
        {
            *groups.get_mut() -= 1;
            if *groups.get() == 0 {
                after.scope = Some(groups.remove_entry().0);
            }
        }
        after.group = Some(group);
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
    clients: Arc<Clients>,
}

/// Why an event was not sent.
pub(super) enum Refused {
    /// Nothing is sent any more.
    Closed,
    /// See [`Life::Gone`].
    Gone,
    /// The interval has not passed for as many other keys as there may be.
    TooManyKeys,
}

/// An event that is to be sent, as the topic sees it.
pub(super) trait Unsent {
    /// Calls code of the application.
    fn key(&self, key_of: &KeyOf) -> ConflationKey;

    /// The event, once. It is asked only if there is someone to have it.
    fn take(&mut self) -> Option<AnyEvent>;
}

impl<T: Send + Sync + 'static> Unsent for Option<T> {
    fn key(&self, key_of: &KeyOf) -> ConflationKey {
        self.as_ref()
            .map_or(ConflationKey::WHOLE_TOPIC, |event| key_of.of(event))
    }

    fn take(&mut self) -> Option<AnyEvent> {
        Some(Arc::new(Self::take(self)?))
    }
}

impl Topic {
    pub(super) fn new(settings: Settings, among: Option<Among>) -> Self {
        Self {
            state: Mutex::new(State::new(&settings)),
            settings,
            among,
        }
    }

    pub(super) const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The state is whole wherever something else could panic.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The time, if it matters. The timer is the application's, so nothing may be locked.
    fn now(&self) -> Option<Instant> {
        let Settings {
            min_interval,
            timer,
            ..
        } = &self.settings;
        min_interval.map(|_| timer.now())
    }

    /// How many members there are for an event. `None` if nobody is to have it, now or later.
    fn members_for(&self, state: &State) -> Result<Option<usize>, Refused> {
        match state.life {
            Life::Open => {}
            Life::Closed => return Err(Refused::Closed),
            Life::Gone => return Err(Refused::Gone),
        }
        let is_for_some = state.members > 0 || self.settings.replay;
        Ok(is_for_some.then_some(state.members))
    }

    /// Sends an event, and says how many members there are.
    pub(super) fn send(self: &Arc<Self>, event: &mut dyn Unsent) -> Result<usize, Refused> {
        // Before the topic is locked, as this is code of the application.
        let key = match self.settings.mode.key_of() {
            None => ConflationKey::WHOLE_TOPIC,
            Some(key_of) => {
                if self.members_for(&self.state())?.is_none() {
                    return Ok(0);
                }
                event.key(key_of)
            }
        };
        let now = self.now();
        let mut after = After::default();
        let sent = {
            let mut state = self.state();
            let Some(members) = self.members_for(&state)? else {
                return Ok(0);
            };
            state.offer(&key, event, now, &mut after).map(|()| members)
        };
        if after.replaced.is_some() {
            let paced = &self.settings.counts.paced;
            paced.fetch_add(1, Ordering::Relaxed);
        }
        after.run(self);
        sent
    }

    /// Takes note of what an event came to for a group.
    fn keep(&self, number: u64, group: u64, outcome: Outcome) {
        let mut dropped = Dropped::default();
        let mut state = self.state();
        state.events.resolved(number, group, outcome, &mut dropped);
        drop(state);
    }

    /// Sends what is due, for the task that waits for it. `None` if nothing is held any more,
    /// and the task is to end. Otherwise it is woken if the time changes.
    pub(super) fn drive(self: &Arc<Self>, waker: &Waker) -> Option<Wake> {
        let now = self.now()?;
        let mut after = After::default();
        let wake = {
            let mut state = self.state();
            let (due, wake) = state.pacing.as_mut()?.drive(now, waker, &mut after);
            state.fan_out_due(due, &mut after);
            wake
        };
        after.run(self);
        wake
    }

    /// The task that waits is gone, so nothing can be held. What is goes out now.
    pub(super) fn drive_ended(self: &Arc<Self>) {
        let mut after = After::default();
        {
            let mut state = self.state();
            let Some(pacing) = &mut state.pacing else {
                return;
            };
            let due = pacing.ended(&mut after);
            state.fan_out_due(due, &mut after);
        }
        after.run(self);
    }

    /// Ends the streams of all members once they have what was sent so far, with what was held
    /// back of it. Returns whether there were any.
    pub(super) fn close(self: &Arc<Self>) -> bool {
        let mut after = After::default();
        let had_members = {
            let mut state = self.state();
            let state = &mut *state;
            if let Some(pacing) = &mut state.pacing {
                let due = pacing.flush(&mut after);
                state.fan_out_due(due, &mut after);
            }
            state.life = Life::Closed;
            state.events.end_replay(&mut after.dropped);
            let places = state.places.iter_mut().flatten();
            after
                .wakers
                .extend(places.filter_map(|place| place.waker.take()));
            state.members > 0
        };
        after.run(self);
        had_members
    }

    /// Without members, it is not the topic of its key any more, unless `keeps_events` and
    /// there are some for those who come later. Returns whether it is gone, or `None` if there
    /// are members.
    fn retire(&self, keeps_events: bool) -> Option<bool> {
        let mut state = self.state();
        if state.members > 0 {
            return None;
        }
        let is_gone = !(keeps_events && state.has_events());
        if is_gone {
            state.life = Life::Gone;
        }
        Some(is_gone)
    }

    /// One more member, which gets what is sent from here on, after what is kept for it.
    pub(super) fn subscribe(self: Arc<Self>, scope: Arc<dyn ScopeValue>) -> Member {
        let mut state = self.state();
        if state.life != Life::Open {
            return Member::failed(closed());
        }
        let reader = state.events.reader();
        let notice = self.settings.notice.then(|| {
            Box::new(Notice {
                skipped: Skipped::default(),
                paced: state.pacing.as_ref().map_or(0, |it| it.replaced()),
            })
        });
        let place = Place {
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
            reader,
            notice,
            scope,
            connection: None,
            client: None,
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
    reader: Reader,
    notice: Option<Box<Notice>>,
    scope: Arc<dyn ScopeValue>,
    /// The WebSocket connection it is of, if any.
    connection: Option<Arc<Connection>>,
    /// Who it counts for, if that is known.
    client: Option<Client>,
    /// The group that it is in once there is room.
    wants: Option<Wants>,
}

/// What a member was not sent since the last answer that said so.
struct Notice {
    skipped: Skipped,
    /// [`Pacing::replaced`] when it was looked at last. For a new member these are the events
    /// that were replaced before it came.
    paced: u64,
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
    /// The key of the event, if [`Distinct`] needs it.
    pub(crate) key: Option<ConflationKey>,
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

    /// Knows what the member was sent, if it is not to be sent the same again.
    pub(crate) fn distinct(&self) -> Option<Distinct<Payload>> {
        let MemberState::In(Joined { topic, .. }) = &self.0 else {
            return None;
        };
        let Settings {
            mode,
            max_bytes,
            budget,
            distinct,
            ..
        } = &topic.settings;
        distinct.then(|| Distinct::new(mode.max_keys(), Share::new(budget, *max_bytes)))
    }

    /// What the member was not sent, if it is to be told. It is up to the caller to start anew
    /// once it was.
    pub(crate) fn skipped(&mut self) -> Option<&mut Skipped> {
        match &mut self.0 {
            MemberState::In(joined) => Some(&mut joined.notice.as_mut()?.skipped),
            MemberState::Failed(_) => None,
        }
    }

    /// Says which WebSocket connection it is of. Fails if that is in too many of the topics to
    /// make another one.
    pub(crate) fn set_connection(&mut self, connection: &Arc<Connection>) -> Result<(), Error> {
        let MemberState::In(joined) = &mut self.0 else {
            return Ok(());
        };
        joined.connection = Some(connection.clone());
        joined.count_for(Client::connection(connection.clone()))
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

    /// The next event for a stream that no field shares. As it has no answers, it is refused if
    /// the hub has an option that is about these.
    pub(super) fn poll_plain(&mut self, cx: &mut Context<'_>) -> Poll<Option<Next>> {
        if let MemberState::In(Joined { topic, .. }) = &self.0
            && (topic.settings.distinct || topic.settings.notice)
        {
            // It leaves the topic with this.
            self.0 = MemberState::Failed(None);
            return Poll::Ready(Some(Next::Failed(not_shared())));
        }
        self.poll_next(cx)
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
    fn count_for(&mut self, client: Client) -> Result<(), Error> {
        let clients = self.topic.among.as_ref().map(|among| &among.clients);
        self.topic.state().come(&client, clients)?;
        self.client = Some(client);
        Ok(())
    }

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
        let mut after = After::default();
        let mut state = self.topic.state();
        let state = &mut *state;
        let settings = &self.topic.settings;
        let mut gap = Gap::default();
        let number = {
            let events = &mut state.events;
            events.next(&mut self.reader, &mut gap, &mut after.dropped)
        };
        if gap != Gap::default() {
            let counts = &settings.counts;
            counts.lagged.fetch_add(gap.lagged, Ordering::Relaxed);
            counts.conflated.fetch_add(gap.conflated, Ordering::Relaxed);
            if gap.lagged > 0 && settings.lag == Lag::End {
                if let Some(number) = number {
                    // It is taken, though nobody gets it.
                    let group = state.places.get(self.number).and_then(Option::as_ref);
                    let group = group.and_then(|place| place.group);
                    state.events.take(number, group, &mut after.dropped);
                }
                return Poll::Ready(Some(Next::Failed(too_far_behind())));
            }
        }
        if let Some(notice) = &mut self.notice {
            let replaced = state.pacing.as_ref().map_or(0, |it| it.replaced());
            let paced = replaced - std::mem::replace(&mut notice.paced, replaced);
            for (cause, count) in [
                (SkipCause::Lagged, gap.lagged),
                (SkipCause::Conflated, gap.conflated),
                (SkipCause::Paced, paced),
            ] {
                notice.skipped.add(cause, count);
            }
        }
        let Some(Some(place)) = state.places.get_mut(self.number) else {
            return Poll::Ready(None);
        };
        let Some(number) = number else {
            if state.life != Life::Open {
                return Poll::Ready(None);
            }
            let waits = place.waker.as_ref();
            if !waits.is_some_and(|waker| waker.will_wake(cx.waker())) {
                after.waker = place.waker.replace(cx.waker().clone());
            }
            return Poll::Pending;
        };
        let group = place.group;
        let key = match settings.distinct {
            true => state.events.key(number).cloned(),
            false => None,
        };
        let Some(entry) = state.events.get(number) else {
            return Poll::Ready(None);
        };
        let event = entry.event.clone();
        let of_group = group.and_then(|id| Some((id, state.groups.get(&id)?)));
        let resolution = of_group.and_then(|(id, group)| {
            let slot = entry.resolution(id)?;
            if slot.is_none() {
                let keep = || Keep {
                    topic: Arc::downgrade(&self.topic),
                    number,
                    group: id,
                    outcome: Outcome {
                        bytes: 0,
                        has_failed: true,
                    },
                };
                let connection = self.connection.as_ref();
                let spawner = &settings.spawner;
                *slot = start(&group.resolver, event.clone(), connection, spawner, keep);
            }
            slot.clone().map(Resolution::wait)
        });
        state.events.take(number, group, &mut after.dropped);
        Poll::Ready(Some(Next::Event(Taken {
            event,
            resolution,
            key,
        })))
    }
}

fn closed() -> Error {
    Error::coded(
        ErrorCode::SubscriptionClosed,
        "There are no more events for this subscription.",
    )
}

fn not_shared() -> Error {
    Error::coded(
        ErrorCode::SubscriptionNotShared,
        "The hub has `distinct` or `report_skipped`, which are only for shared fields.",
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
        let mut after = After::default();
        let is_empty = {
            let mut state = self.topic.state();
            let state = &mut *state;
            let Some(place) = state.places.get_mut(self.number).and_then(Option::take) else {
                return;
            };
            state.members -= 1;
            state.free.push(self.number);
            let dropped = &mut after.dropped;
            state.events.leave(&self.reader, place.group, dropped);
            let settings = &self.topic.settings;
            subtract(&settings.counts.members);
            match place.group {
                Some(id) => state.leave(settings, self, id, &mut after),
                None => subtract(&settings.counts.alone),
            }
            if let Some(client) = self.client.take() {
                state.go(client, &mut after);
            }
            after.waker = place.waker;
            if state.members == 0 {
                subtract(&settings.counts.topics);
                state.scopes = HashMap::default();
                state.clients = HashMap::default();
                state.places = Vec::new();
                state.free = Vec::new();
                state.by_key = HashMap::default();
                // What is held is for nobody.
                if !settings.replay
                    && let Some(pacing) = &mut state.pacing
                {
                    let due = pacing.flush(&mut after);
                    after.due.push(due);
                }
            }
            state.members == 0
        };
        after.run(&self.topic);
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
    clients: Arc<Clients>,
}

struct AllTopics<K> {
    by_key: HashMap<K, TopicOf>,
    /// The keys of the topics that are only there for the events that they keep, by when they
    /// were last of use.
    idle: BTreeMap<u64, K>,
    /// The last time that a topic was.
    time: u64,
    /// Nothing is sent any more.
    is_closed: bool,
}

/// The topic of a key.
struct TopicOf {
    topic: Arc<Topic>,
    /// Its time in [`AllTopics::idle`], if it has no members.
    idle: Option<u64>,
}

impl<K: Clone + Eq + Hash> AllTopics<K> {
    /// The topic of a key is only there for its events, and was of use now. Gives a key to drop
    /// once nothing is locked.
    fn set_idle(&mut self, key: &K) -> Option<K> {
        let of_key = self.by_key.get_mut(key)?;
        self.time += 1;
        let before = of_key.idle.replace(self.time);
        self.idle.insert(self.time, key.clone());
        before.and_then(|time| self.idle.remove(&time))
    }

    /// Makes room for one more topic, and gives what is to be dropped for it once nothing is
    /// locked.
    fn make_room(&mut self, max_topics: usize) -> Result<Option<(K, TopicOf)>, Full> {
        if self.by_key.len() < max_topics {
            return Ok(None);
        }
        let (_, key) = self.idle.pop_first().ok_or(Full)?;
        let removed = self.by_key.remove_entry(&key);
        if let Some((_, of_key)) = &removed {
            of_key.topic.retire(false);
        }
        Ok(removed)
    }
}

/// There are as many topics as there may be, and all have members.
struct Full;

/// All of the topics are closed.
pub(super) struct Closed;

impl<K> Topics<K> {
    pub(super) const fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(super) fn new(settings: Settings, max_topics: usize) -> Self {
        Self {
            all: Mutex::new(AllTopics {
                by_key: HashMap::default(),
                idle: BTreeMap::new(),
                time: 0,
                is_closed: false,
            }),
            settings,
            max_topics,
            clients: Clients::new(max_topics.div_ceil(32).max(16)),
        }
    }

    fn all(&self) -> MutexGuard<'_, AllTopics<K>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the streams of all topics, and lets go of them. There are none after this.
    pub(super) fn close(&self) {
        let (topics, idle) = {
            let mut all = self.all();
            all.is_closed = true;
            (take(&mut all.by_key), take(&mut all.idle))
        };
        for of_key in topics.values() {
            of_key.topic.close();
        }
        drop(idle);
    }
}

impl<K: Clone + Eq + Hash + Send + Sync + 'static> Topics<K> {
    /// The topic that an event is sent to. `None` if nobody is to have the event. If events
    /// are kept for those who come later, there is one also without members.
    pub(super) fn get(self: &Arc<Self>, key: &K) -> Result<Option<Arc<Topic>>, Closed> {
        let _key;
        let _topic;
        let mut all = self.all();
        if all.is_closed {
            return Err(Closed);
        }
        if let Some(of_key) = all.by_key.get(key) {
            let topic = of_key.topic.clone();
            _key = match of_key.idle {
                Some(_) => all.set_idle(key),
                None => None,
            };
            return Ok(Some(topic));
        }
        if !self.settings.replay {
            return Ok(None);
        }
        let Ok(removed) = all.make_room(self.max_topics) else {
            return Ok(None);
        };
        _topic = removed;
        let topic = self.add(&mut all, key);
        _key = all.set_idle(key);
        Ok(Some(topic))
    }

    /// Makes the topic of a key that has none.
    fn add(self: &Arc<Self>, all: &mut AllTopics<K>, key: &K) -> Arc<Topic> {
        let (topics, own) = (Arc::downgrade(self), key.clone());
        let among = Among {
            on_empty: Box::new(move || Self::remove(&topics, &own)),
            clients: self.clients.clone(),
        };
        let topic = Arc::new(Topic::new(self.settings.clone(), Some(among)));
        let of_key = TopicOf {
            topic: topic.clone(),
            idle: None,
        };
        all.by_key.insert(key.clone(), of_key);
        topic
    }

    /// Ends the streams of one topic, and forgets its events. Whoever subscribes to its key
    /// next has a new one. Returns whether there were members.
    pub(super) fn close_topic(&self, key: &K) -> bool {
        let (removed, _idle) = {
            let mut all = self.all();
            let removed = all.by_key.remove_entry(key);
            let idle = removed.as_ref().and_then(|(_, of_key)| of_key.idle);
            let idle = idle.and_then(|time| all.idle.remove(&time));
            (removed, idle)
        };
        removed.is_some_and(|(_, of_key)| of_key.topic.close())
    }

    pub(super) fn subscribe(self: &Arc<Self>, key: &K, scope: Arc<dyn ScopeValue>) -> Member {
        let _key;
        let _topic;
        let mut all = self.all();
        if all.is_closed {
            return Member::failed(closed());
        }
        if let Some(of_key) = all.by_key.get_mut(key) {
            let (topic, idle) = (of_key.topic.clone(), of_key.idle.take());
            _key = idle.and_then(|time| all.idle.remove(&time));
            // It stays, as nobody takes it out while this is locked.
            return topic.subscribe(scope);
        }
        let Ok(removed) = all.make_room(self.max_topics) else {
            return Member::failed(too_many_topics());
        };
        _topic = removed;
        self.add(&mut all, key).subscribe(scope)
    }

    /// The last member of a topic is gone. It stays if it has events for those who come later.
    /// Someone may have subscribed meanwhile.
    fn remove(topics: &Weak<Self>, key: &K) {
        let Some(topics) = topics.upgrade() else {
            return;
        };
        let _key;
        let _topic;
        let mut all = topics.all();
        let Some(of_key) = all.by_key.get(key) else {
            return;
        };
        match of_key.topic.retire(topics.settings.replay) {
            None => return,
            Some(false) => {
                _key = all.set_idle(key);
                return;
            }
            Some(true) => {}
        }
        let idle = of_key.idle;
        _key = idle.and_then(|time| all.idle.remove(&time));
        _topic = all.by_key.remove_entry(key);
        // It has room for as many as there ever were.
        if all.by_key.is_empty() {
            all.by_key = HashMap::default();
        }
    }
}
