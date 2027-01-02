// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One topic: its subscribers, their groups, and what is sent to them.
//!
//! Nothing in here depends on the type of the events.

use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, VecDeque, hash_map},
    hash::{BuildHasher, Hash, Hasher},
    mem::{replace, take},
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use futures_util::FutureExt;

use super::{
    Lag,
    answers::{Answers, Budget, Holder, Share},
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
    /// In how many groups of a topic a client may be, so that it leaves some to others.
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
        match AssertUnwindSafe(work).catch_unwind().await {
            Ok(payload) => {
                let payload = payload?;
                keep.set(&payload);
                Some(payload)
            }
            // The members have no answer.
            Err(_) => {
                keep.set_panicked();
                None
            }
        }
    });
    Some(Resolution::new(work, spawner.clone()))
}

/// Tells the topic what the work came to, also if it is dropped.
struct Keep {
    topic: Weak<Topic>,
    /// Of the event.
    number: u64,
    group: u64,
    /// The number of the resolution.
    asked: u64,
    outcome: Outcome,
}

impl Keep {
    /// A method, so that the work has all of it.
    fn set(&mut self, payload: &Payload) {
        self.outcome = Outcome::Answer {
            bytes: payload.bytes(),
            has_errors: payload.has_errors(),
        };
    }

    /// A method for the same reason.
    fn set_panicked(&mut self) {
        self.outcome = Outcome::Panicked;
    }
}

impl Drop for Keep {
    fn drop(&mut self) {
        if let Some(topic) = self.topic.upgrade() {
            topic.keep(self);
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

/// A group without members that has kept events for which one of its resolvers panicked. A group
/// with the same key has its number, and so knows of them.
struct Panicked {
    key: Arc<HashedKey>,
    /// The key is only the same while this is there, see [`GroupKey`].
    _resolver: Arc<dyn Resolve>,
    group: u64,
    /// The numbers of these events.
    events: Vec<u64>,
}

/// How many of them a topic has at most. The one that is there for the longest time goes first.
const MAX_PANICKED: usize = 64;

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
    /// Where it was in [`State::waiting`] last. It is still there if that has its number.
    waits_at: usize,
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
    /// The members that wait for an event, by their numbers, in no order. An event takes all of
    /// it in one step, so it costs nothing for those who do not wait, nor for each that does
    /// while the topic is locked.
    waiting: Vec<(usize, Waker)>,
    members: usize,
    /// The last number of a group.
    last_group: u64,
    /// The last number of a resolution, see [`Entry::resolution`].
    asked: u64,
    groups: BTreeMap<u64, Group>,
    by_key: HashMap<Arc<HashedKey>, u64>,
    /// The oldest one is the first.
    panicked: VecDeque<Panicked>,
    /// How many groups there are of a scope.
    scopes: HashMap<ScopeOf, usize>,
    clients: HashMap<Client, OfClient>,
    /// Another one each time that someone without a group may find one: a group comes or goes, or
    /// a client that was in as many as it may be leaves one.
    version: u64,
}

/// What is done once the topic is not locked. This may be code of the application that uses the
/// topic, which is so too for what is dropped.
#[derive(Default)]
pub(super) struct After {
    dropped: Dropped,
    group: Option<Group>,
    panicked: Vec<Panicked>,
    scope: Option<ScopeOf>,
    clients: Vec<Client>,
    of_client: Option<OfClient>,
    waker: Option<Waker>,
    /// Of the members.
    wakers: Vec<(usize, Waker)>,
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
        for (_, waker) in take(&mut self.wakers) {
            waker.wake();
        }
        if let Some(waker) = self.drive.take() {
            waker.wake();
        }
        if self.starts_drive {
            Drive::spawn(topic, &topic.settings.spawner, &topic.settings.timer);
        }
    }
}

impl State {
    fn new(settings: &Settings, topic: Weak<Topic>) -> Self {
        let mode = &settings.mode;
        let answers = Answers::new(settings.max_bytes, Share::new(&settings.budget, topic));
        let pacing = |interval| Box::new(Pacing::new(interval, mode.max_keys()));
        Self {
            life: Life::Open,
            events: Events::new(mode, settings.capacity, answers, settings.replay),
            pacing: settings.min_interval.map(pacing),
            places: Vec::new(),
            free: Vec::new(),
            waiting: Vec::new(),
            members: 0,
            last_group: 0,
            asked: 0,
            groups: BTreeMap::new(),
            by_key: HashMap::default(),
            panicked: VecDeque::new(),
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
        after.panicked.append(&mut self.forget_panics());
        self.wake_all(after);
    }

    /// Forgets the groups without members whose events are all gone. Gives what is to be dropped
    /// once the topic is not locked.
    #[must_use]
    fn forget_panics(&mut self) -> Vec<Panicked> {
        let mut forgotten = Vec::new();
        if self.panicked.is_empty() {
            return forgotten;
        }
        for it in take(&mut self.panicked) {
            match it.events.iter().any(|it| self.events.get(*it).is_some()) {
                true => self.panicked.push_back(it),
                false => forgotten.push(it),
            }
        }
        forgotten
    }

    /// A member takes an event. If that was the last one to have it, the groups that are there
    /// only for the event go as well. These are to be dropped once the topic is not locked.
    #[must_use]
    fn take(&mut self, number: u64, group: Option<u64>, dropped: &mut Dropped) -> Vec<Panicked> {
        self.events.take(number, group, dropped);
        // Others can have gone only if this one has.
        if self.panicked.is_empty() || self.events.get(number).is_some() {
            return Vec::new();
        }
        self.forget_panics()
    }

    /// Keeps the number of a group that is gone, for the events for which a resolver panicked.
    fn keep_panics(&mut self, panicked: Panicked, after: &mut After) {
        after.panicked.append(&mut self.forget_panics());
        if self.panicked.len() >= MAX_PANICKED
            && let Some(oldest) = self.panicked.pop_front()
        {
            self.events.forget_panics(oldest.group, &oldest.events);
            after.panicked.push(oldest);
        }
        self.panicked.push_back(panicked);
    }

    /// Nobody can wait again before this is unlocked, so the first time takes all of them.
    fn wake_all(&mut self, after: &mut After) {
        if !self.waiting.is_empty() {
            // As many may wait again.
            let next = Vec::with_capacity(self.waiting.len());
            after.wakers.append(&mut replace(&mut self.waiting, next));
        }
    }

    /// A member waits, unless it is gone. Gives a waker to drop.
    fn wait(&mut self, number: usize, waker: &Waker) -> Option<Waker> {
        let Some(Some(place)) = self.places.get_mut(number) else {
            return None;
        };
        match self.waiting.get_mut(place.waits_at) {
            Some((it, before)) if *it == number => {
                (!before.will_wake(waker)).then(|| replace(before, waker.clone()))
            }
            _ => {
                place.waits_at = self.waiting.len();
                self.waiting.push((number, waker.clone()));
                None
            }
        }
    }

    /// A member that is gone does not wait any more. Gives a waker to drop.
    fn end_wait(&mut self, number: usize, place: &Place) -> Option<Waker> {
        let at = place.waits_at;
        if self.waiting.get(at).is_none_or(|(it, _)| *it != number) {
            return None;
        }
        let (_, waker) = self.waiting.swap_remove(at);
        // The last one is there now.
        if let Some((moved, _)) = self.waiting.get(at)
            && let Some(Some(place)) = self.places.get_mut(*moved)
        {
            place.waits_at = at;
        }
        Some(waker)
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
        after: &mut After,
    ) -> bool {
        let known = self.by_key.get(key).copied();
        if let Some(client) = &joined.client
            && let Some(of_client) = self.clients.get(client)
            && of_client.groups >= settings.max_groups_of_one()
        {
            // It can only be one more in a group that it is in.
            let group = known.and_then(|id| self.groups.get(&id));
            if group.is_none_or(|group| !group.clients.contains_key(client)) {
                return false;
            }
        }
        let Some(Some(place)) = self.places.get_mut(joined.number) else {
            return false;
        };
        let id = match known {
            Some(id) => id,
            None => {
                let scope = ScopeOf(key.clone());
                let of_scope = self.scopes.get(&scope).copied().unwrap_or_default();
                let is_new = of_scope == 0;
                if of_scope >= settings.max_groups
                    || (is_new && self.scopes.len() >= settings.max_scopes)
                {
                    return false;
                }
                let panicked = self.panicked.iter().position(|it| it.key == *key);
                *self.scopes.entry(scope).or_default() += 1;
                let group = Group {
                    key: key.clone(),
                    members: 0,
                    resolver: resolver(),
                    clients: HashMap::default(),
                };
                let id = match panicked.and_then(|at| self.panicked.remove(at)) {
                    Some(it) => {
                        let id = it.group;
                        after.panicked.push(it);
                        id
                    }
                    None => {
                        self.last_group += 1;
                        self.last_group
                    }
                };
                self.version += 1;
                self.groups.insert(id, group);
                self.by_key.insert(key.clone(), id);
                add(&settings.counts.groups);
                id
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

    /// One more member of a client. Fails if the client has its share of the topics, and is not
    /// in this one.
    fn come(&mut self, client: &Client, clients: Option<&Arc<Clients>>) -> Result<(), Error> {
        if let Some(of_client) = self.clients.get_mut(client) {
            of_client.members += 1;
            return Ok(());
        }
        let charge = clients.map(|clients| {
            let charge = clients.charge(client);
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
        if let Some(of_client) = self.clients.get_mut(&client) {
            of_client.members -= 1;
            if of_client.members == 0
                && let Some((client, of_client)) = self.clients.remove_entry(&client)
            {
                after.clients.push(client);
                after.of_client = Some(of_client);
            }
        }
        after.clients.push(client);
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
                    if of_client.groups >= settings.max_groups_of_one() {
                        self.version += 1;
                    }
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
        let events = self.events.forget_group(id, &mut after.dropped);
        if !events.is_empty() {
            let panicked = Panicked {
                key: group.key.clone(),
                _resolver: group.resolver.clone(),
                group: id,
                events,
            };
            self.keep_panics(panicked, after);
        }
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

impl Holder for Topic {
    fn let_go(&self, bytes: usize) {
        let mut dropped = Dropped::default();
        let mut state = self.state();
        state.events.let_go(bytes, &mut dropped);
        drop(state);
    }
}

/// The events of a hub, or of one key, and who gets them.
pub(crate) struct Topic {
    state: Mutex<State>,
    settings: Settings,
    /// For one of several topics.
    among: Option<Among>,
}

type MakeRoom = Box<dyn Fn(&Topic) -> Result<(), Full> + Send + Sync>;

/// What a topic is among.
pub(super) struct Among {
    /// Told when the last member is gone.
    on_empty: Box<dyn Fn() + Send + Sync>,
    /// Told that a member stays in this topic, which may have been made without room for it. If
    /// there is still none, the member is refused.
    make_room: MakeRoom,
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
    pub(super) fn new(settings: Settings, among: Option<Among>) -> Arc<Self> {
        Arc::new_cyclic(|own: &Weak<Self>| Self {
            state: Mutex::new(State::new(&settings, own.clone())),
            settings,
            among,
        })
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
    ///
    /// `known` is the key of the event once that is known. It is for those who send the same
    /// event to another topic if this one is [gone](Refused::Gone).
    pub(super) fn send(
        self: &Arc<Self>,
        event: &mut dyn Unsent,
        known: &mut Option<ConflationKey>,
    ) -> Result<usize, Refused> {
        // Before the topic is locked, as this is code of the application.
        let key = match (self.settings.mode.key_of(), &*known) {
            (None, _) => ConflationKey::WHOLE_TOPIC,
            (Some(_), Some(key)) => key.clone(),
            (Some(key_of), None) => {
                if self.members_for(&self.state())?.is_none() {
                    return Ok(0);
                }
                known.insert(event.key(key_of)).clone()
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
    fn keep(&self, keep: &Keep) {
        let Keep {
            number,
            group,
            asked,
            outcome,
            ..
        } = *keep;
        let mut dropped = Dropped::default();
        let mut state = self.state();
        let events = &mut state.events;
        events.resolved(number, group, asked, outcome, &mut dropped);
        drop(state);
        self.settings.budget.make_room();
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
            after.panicked.append(&mut state.forget_panics());
            state.wake_all(&mut after);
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
    /// `None` if nothing is sent any more.
    fn joined(self: Arc<Self>, scope: &Arc<dyn ScopeValue>) -> Option<Member> {
        let mut state = self.state();
        if state.life != Life::Open {
            return None;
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
            waits_at: 0,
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
        Some(Member(MemberState::In(Joined {
            topic: self,
            number,
            reader,
            notice,
            scope: scope.clone(),
            connection: None,
            client: None,
            wants: None,
            may_owe_room: false,
        })))
    }

    /// The same for the only topic of a hub.
    pub(super) fn subscribe(self: Arc<Self>, scope: &Arc<dyn ScopeValue>) -> Member {
        self.joined(scope)
            .unwrap_or_else(|| Member::failed(closed()))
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
    /// The group that it is in once there is room. In a box, as nearly all have none.
    wants: Option<Box<Wants>>,
    /// The topic had no room when it came, see [`TopicOf::owes_room`]. It is not known yet that
    /// this member is not refused.
    may_owe_room: bool,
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
    pub(crate) what: What,
    /// The key of the event, if [`Distinct`] needs it.
    pub(crate) key: Option<ConflationKey>,
}

/// What a member has of an event.
pub(crate) enum What {
    /// It is to resolve this itself.
    Event(AnyEvent),
    /// The answer of its group, which has the event for as long as it is resolved.
    Answer(Wait<Payload>),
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
        distinct.then(|| Distinct::new(mode.max_keys(), *max_bytes, budget))
    }

    /// What the member was not sent, if it is to be told. It is up to the caller to start anew
    /// once it was.
    pub(crate) fn skipped(&mut self) -> Option<&mut Skipped> {
        match &mut self.0 {
            MemberState::In(joined) => Some(&mut joined.notice.as_mut()?.skipped),
            MemberState::Failed(_) => None,
        }
    }

    /// A subscription starts with it, which is of this WebSocket connection, if any. It counts
    /// for that unless it is known for whom it does. Fails if that is in as many other topics as
    /// it may be, or if there are too many topics.
    pub(crate) fn start(&mut self, connection: Option<&Arc<Connection>>) -> Result<(), Error> {
        let MemberState::In(joined) = &mut self.0 else {
            return Ok(());
        };
        joined.connection = connection.cloned();
        match (connection, &joined.client) {
            (Some(connection), None) => joined.count_for(Client::Connection(connection.clone())),
            _ => joined.make_room(),
        }
    }

    /// Counts for this client from here on. Only gets an error if that is in as many other
    /// topics as it may be, or if there are too many topics.
    pub(super) fn set_client(&mut self, client: ConflationKey) {
        if let MemberState::In(joined) = &mut self.0
            && let Err(err) = joined.count_for(Client::Named(client))
        {
            self.0 = MemberState::Failed(Some(err));
        }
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
        let mut after = After::default();
        let seen = {
            let mut state = joined.topic.state();
            if state.join(settings, joined, &key, &mut resolver, &mut after) {
                return;
            }
            state.version
        };
        if settings.max_groups > 0 {
            joined.wants = Some(Box::new(Wants {
                key,
                resolver: resolver(),
                seen,
            }));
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
    /// It is in no group yet.
    fn count_for(&mut self, client: Client) -> Result<(), Error> {
        if self.client.as_ref() == Some(&client) {
            return Ok(());
        }
        let mut after = After::default();
        let before = self.client.take();
        let clients = self.topic.among.as_ref().map(|among| &among.clients);
        {
            let mut state = self.topic.state();
            if let Some(before) = before {
                state.go(before, &mut after);
            }
            state.come(&client, clients)?;
        }
        self.client = Some(client);
        self.make_room()
    }

    /// It stays if there is room for its topic, or if a topic without members can go for that.
    fn make_room(&mut self) -> Result<(), Error> {
        if replace(&mut self.may_owe_room, false)
            && let Some(among) = &self.topic.among
        {
            return (among.make_room)(&self.topic).map_err(|Full| too_many_topics());
        }
        Ok(())
    }

    /// Looks once more for a group, before the member takes an event.
    fn join_again(&mut self) -> Option<Box<Wants>> {
        let mut wants = self.wants.take()?;
        let mut after = After::default();
        let mut state = self.topic.state();
        let resolver = &wants.resolver;
        let is_new = state.version != wants.seen;
        let mut resolver = || resolver.clone();
        let settings = &self.topic.settings;
        if is_new && state.join(settings, self, &wants.key, &mut resolver, &mut after) {
            drop(state);
            return Some(wants);
        }
        wants.seen = state.version;
        drop(state);
        self.wants = Some(wants);
        None
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Next>> {
        if let Err(err) = self.make_room() {
            return Poll::Ready(Some(Next::Failed(err)));
        }
        drop(self.join_again());
        // Dropped once the topic is not locked, see `After`.
        let mut dropped = Dropped::default();
        let _panicked;
        let _waited;
        let mut state = self.topic.state();
        let state = &mut *state;
        let settings = &self.topic.settings;
        let mut gap = Gap::default();
        let number = {
            let events = &mut state.events;
            events.next(&mut self.reader, &mut gap, &mut dropped)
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
                    _panicked = state.take(number, group, &mut dropped);
                }
                return Poll::Ready(Some(Next::Failed(too_far_behind())));
            }
        }
        if let Some(notice) = &mut self.notice {
            let replaced = state.pacing.as_ref().map_or(0, |it| it.replaced());
            let paced = replaced - replace(&mut notice.paced, replaced);
            for (cause, count) in [
                (SkipCause::Lagged, gap.lagged),
                (SkipCause::Conflated, gap.conflated),
                (SkipCause::Paced, paced),
            ] {
                notice.skipped.add(cause, count);
            }
        }
        let Some(number) = number else {
            if state.life != Life::Open {
                return Poll::Ready(None);
            }
            _waited = state.wait(self.number, cx.waker());
            return Poll::Pending;
        };
        let Some(Some(place)) = state.places.get(self.number) else {
            return Poll::Ready(None);
        };
        let group = place.group;
        let key = match settings.distinct {
            true => state.events.key(number).cloned(),
            false => None,
        };
        let Some(entry) = state.events.get(number) else {
            return Poll::Ready(None);
        };
        let of_group = group.and_then(|id| Some((id, state.groups.get(&id)?)));
        let resolution = of_group.and_then(|(id, group)| {
            let resolution = entry.resolution(id, &mut state.asked, |event, asked| {
                let keep = || Keep {
                    topic: Arc::downgrade(&self.topic),
                    number,
                    group: id,
                    asked,
                    outcome: Outcome::Dropped,
                };
                let connection = self.connection.as_ref();
                let spawner = &settings.spawner;
                start(&group.resolver, event.clone(), connection, spawner, keep)
            });
            resolution.map(Resolution::wait)
        });
        let what = resolution.map_or_else(|| What::Event(entry.event.clone()), What::Answer);
        _panicked = state.take(number, group, &mut dropped);
        Poll::Ready(Some(Next::Event(Taken { what, key })))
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
            after.panicked.append(&mut state.forget_panics());
            if let Some(client) = self.client.take() {
                state.go(client, &mut after);
            }
            after.waker = state.end_wait(self.number, &place);
            if state.members == 0 {
                subtract(&settings.counts.topics);
                state.scopes = HashMap::default();
                state.clients = HashMap::default();
                state.places = Vec::new();
                state.free = Vec::new();
                state.waiting = Vec::new();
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
///
/// All of them are locked only to find a topic or to make one. What is then done with it, as to
/// subscribe or to send an event, locks only the topic. Meanwhile it can be taken out or closed.
/// Then it says so, as its [`Life`] is changed while it is locked, and whoever comes to it looks
/// for the topic of the key again.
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
    /// were last of use. Someone may have subscribed to one since: it is asked before it goes.
    idle: BTreeMap<u64, K>,
    /// The last time that a topic was.
    time: u64,
    /// Nothing is sent any more.
    is_closed: bool,
}

/// The topic of a key.
struct TopicOf {
    topic: Arc<Topic>,
    /// Its time in [`AllTopics::idle`], if it had no members then.
    idle: Option<u64>,
    /// It is there without room, until one of its members is known to stay. Then a topic
    /// without members goes for it. If there is none, that member is refused, as are the others
    /// of this topic. So there are never more topics too many than there are of these.
    owes_room: bool,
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

    /// One topic goes if there are more than `most`.
    fn make_room(&mut self, most: usize, forgotten: &mut Forgotten<K>) -> Result<(), Full> {
        match self.by_key.len() <= most || self.forget_first(forgotten) {
            true => Ok(()),
            false => Err(Full),
        }
    }

    /// Forgets the topic without members that was not of use for the longest time. `false` if
    /// there is none.
    fn forget_first(&mut self, forgotten: &mut Forgotten<K>) -> bool {
        while let Some((_, key)) = self.idle.pop_first() {
            let mut is_gone = false;
            if let Some(of_key) = self.by_key.get_mut(&key) {
                of_key.idle = None;
                is_gone = of_key.topic.retire(false).is_some();
            }
            if is_gone && let Some((key, of_key)) = self.by_key.remove_entry(&key) {
                forgotten.keys.push(key);
                forgotten.topics.push(of_key);
            }
            forgotten.keys.push(key);
            if is_gone {
                return true;
            }
        }
        false
    }

    /// Whether so many topics have no members, so that they can be forgotten. Those that seemed
    /// to be are not looked at again; their keys are given to `dropped`.
    fn has_idle(&mut self, count: usize, dropped: &mut Vec<K>) -> bool {
        let (mut found, mut in_use) = (0, Vec::new());
        for (time, key) in &self.idle {
            if found == count {
                break;
            }
            match self.by_key.get(key) {
                Some(of_key) if of_key.topic.state().members == 0 => found += 1,
                _ => in_use.push(*time),
            }
        }
        for time in in_use {
            if let Some(key) = self.idle.remove(&time) {
                if let Some(of_key) = self.by_key.get_mut(&key) {
                    of_key.idle = None;
                }
                dropped.push(key);
            }
        }
        found == count
    }
}

/// What is to be dropped once nothing is locked, as it is of the application.
struct Forgotten<K> {
    keys: Vec<K>,
    topics: Vec<TopicOf>,
}

impl<K> Default for Forgotten<K> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            topics: Vec::new(),
        }
    }
}

/// So many topics there may be too many, see [`TopicOf::owes_room`]. When one of them is made,
/// there is another one without members for each.
const MAX_OWED: usize = 64;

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

    pub(super) fn is_closed(&self) -> bool {
        self.all().is_closed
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
        let mut forgotten = Forgotten::default();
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
        let most = self.max_topics.saturating_sub(1);
        if all.make_room(most, &mut forgotten).is_err() {
            return Ok(None);
        }
        let topic = self.add(&mut all, key, false);
        _key = all.set_idle(key);
        Ok(Some(topic))
    }

    /// Makes the topic of a key that has none.
    fn add(self: &Arc<Self>, all: &mut AllTopics<K>, key: &K, owes_room: bool) -> Arc<Topic> {
        let (topics, own) = (Arc::downgrade(self), key.clone());
        let (all_topics, same) = (topics.clone(), key.clone());
        let among = Among {
            on_empty: Box::new(move || Self::remove(&topics, &own)),
            make_room: Box::new(move |topic| Self::make_room(&all_topics, &same, topic)),
            clients: self.clients.clone(),
        };
        let topic = Topic::new(self.settings.clone(), Some(among));
        let of_key = TopicOf {
            topic: topic.clone(),
            idle: None,
            owes_room,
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

    pub(super) fn subscribe(self: &Arc<Self>, key: &K, scope: &Arc<dyn ScopeValue>) -> Member {
        loop {
            match self.get_or_add(key) {
                Err(err) => return Member::failed(err),
                Ok((topic, owes_room)) => {
                    // If it is not the one of the key any more, there is or will be another one.
                    if let Some(mut member) = topic.joined(scope) {
                        if let MemberState::In(joined) = &mut member.0 {
                            joined.may_owe_room = owes_room;
                        }
                        return member;
                    }
                }
            }
        }
    }

    /// The topic to subscribe to, and whether it [owes room](TopicOf::owes_room). None goes for
    /// it here: who subscribes is known only later, and may be refused.
    fn get_or_add(self: &Arc<Self>, key: &K) -> Result<(Arc<Topic>, bool), Error> {
        let _key;
        let mut _in_use = Vec::new();
        let mut all = self.all();
        if all.is_closed {
            return Err(closed());
        }
        if let Some(of_key) = all.by_key.get_mut(key) {
            let (topic, idle) = (of_key.topic.clone(), of_key.idle.take());
            let owes_room = of_key.owes_room;
            _key = idle.and_then(|time| all.idle.remove(&time));
            return Ok((topic, owes_room));
        }
        let many = (all.by_key.len() + 1).saturating_sub(self.max_topics);
        if many > MAX_OWED || !all.has_idle(many, &mut _in_use) {
            return Err(too_many_topics());
        }
        let owes_room = many > 0;
        Ok((self.add(&mut all, key, owes_room), owes_room))
    }

    /// A member stays in a topic. If that owes room, one without members goes for it. Fails if
    /// there is none, as others have subscribed to those since.
    fn make_room(topics: &Weak<Self>, key: &K, topic: &Topic) -> Result<(), Full> {
        let Some(topics) = topics.upgrade() else {
            return Ok(());
        };
        let mut forgotten = Forgotten::default();
        let mut all = topics.all();
        let owes_room = |of_key: &&mut TopicOf| {
            // It may be closed, and the key may have another one.
            of_key.owes_room && std::ptr::eq(&*of_key.topic, topic)
        };
        if all.by_key.get_mut(key).filter(owes_room).is_none() {
            return Ok(());
        }
        all.make_room(topics.max_topics, &mut forgotten)?;
        if let Some(of_key) = all.by_key.get_mut(key) {
            of_key.owes_room = false;
        }
        Ok(())
    }

    /// The last member of a topic is gone. It stays if it has events for those who come later.
    /// Someone may have subscribed meanwhile.
    fn remove(topics: &Weak<Self>, key: &K) {
        let Some(topics) = topics.upgrade() else {
            return;
        };
        let _key;
        let _topic;
        let mut forgotten = Forgotten::default();
        let mut all = topics.all();
        let Some(of_key) = all.by_key.get_mut(key) else {
            return;
        };
        match of_key.topic.retire(topics.settings.replay) {
            None => return,
            Some(false) => {
                let owes_room = of_key.owes_room;
                _key = all.set_idle(key);
                // It stays for an event, which makes room as any other one. If no topic can go,
                // nor this one, someone subscribes to it just now, and makes the room.
                if owes_room
                    && all.make_room(topics.max_topics, &mut forgotten).is_ok()
                    && let Some(of_key) = all.by_key.get_mut(key)
                {
                    of_key.owes_room = false;
                }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::{
        future::BoxFuture,
        task::{FutureObj, Spawn, SpawnError, noop_waker},
    };

    use super::{super::SharedOptions, *};

    struct Nothing;

    impl Spawn for Nothing {
        fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            Err(SpawnError::shutdown())
        }
    }

    impl Timer for Nothing {
        fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
            Box::pin(std::future::pending())
        }
    }

    fn topics(options: SharedOptions<u8>) -> Arc<Topics<u8>> {
        let (settings, max_topics) = options.settings(Arc::new(Nothing), Arc::new(Nothing));
        Arc::new(Topics::new(settings, max_topics))
    }

    fn count(topics: &Topics<u8>) -> usize {
        topics.settings.counts.members.load(Ordering::Relaxed)
    }

    fn is_waiting(member: &mut Member) -> bool {
        let waker = noop_waker();
        member
            .poll_next(&mut Context::from_waker(&waker))
            .is_pending()
    }

    /// Between the two steps of a subscription, the topic can go.
    #[test]
    fn a_topic_that_is_gone_is_looked_for_again() {
        let scope: Arc<dyn ScopeValue> = Arc::new(());
        for replay in [false, true] {
            let options = SharedOptions::new(8, Lag::Skip).max_topics(1);
            let topics = topics(match replay {
                true => options.replay(),
                false => options,
            });
            let (found, _) = topics.get_or_add(&1).unwrap();
            // Another subscriber comes and goes, and with it the topic, as there is no event.
            drop(topics.subscribe(&1, &scope));
            assert!(found.joined(&scope).is_none());
            let member = topics.subscribe(&1, &scope);
            assert!(member.scope().is_some());

            // The topic of the key is closed, and the next one to subscribe has a new one.
            let (found, _) = topics.get_or_add(&1).unwrap();
            assert!(topics.close_topic(&1));
            assert!(found.joined(&scope).is_none());
            drop(member);
            assert!(is_waiting(&mut topics.subscribe(&1, &scope)));
            assert_eq!(count(&topics), 0);
        }
    }

    /// One that was without subscribers for a moment is not forgotten with those it has.
    #[test]
    fn a_topic_with_subscribers_makes_no_room() {
        let scope: Arc<dyn ScopeValue> = Arc::new(());
        let options = SharedOptions::new(8, Lag::Skip).max_topics(1).replay();
        let topics = topics(options);
        let sent = |key| topics.get(&key).ok().flatten();
        let sent = |key| sent(key).map(|topic| topic.send(&mut Some(7_u8), &mut None).ok());
        assert_eq!(sent(1), Some(Some(0)));
        let (found, _) = topics.get_or_add(&1).unwrap();
        // Another subscriber leaves meanwhile, so it seems that there is none.
        drop(topics.subscribe(&1, &scope));
        let mut member = found.joined(&scope).unwrap();
        assert!(!is_waiting(&mut member));
        // There is no room for another topic.
        assert_eq!(sent(2), None);
        assert!(topics.subscribe(&2, &scope).take_failure().is_some());
        assert_eq!(sent(1), Some(Some(1)));
        assert!(!is_waiting(&mut member));
        drop(member);
        assert_eq!(sent(2), Some(Some(0)));
        assert_eq!(topics.all().by_key.len(), 1);
    }

    /// Before it is known who subscribes, there are too many topics, but not without a bound.
    #[test]
    fn who_subscribes_makes_room_later() {
        let scope: Arc<dyn ScopeValue> = Arc::new(());
        let topics = topics(SharedOptions::new(8, Lag::Skip).max_topics(100).replay());
        for key in 0..100 {
            let topic = topics.get(&key).ok().flatten().unwrap();
            assert_eq!(topic.send(&mut Some(7_u8), &mut None).ok(), Some(0));
        }
        let mut members = Vec::from_iter((100..200).map(|key| topics.subscribe(&key, &scope)));
        let counts = || {
            let all = topics.all();
            (all.by_key.len(), all.idle.len())
        };
        // The others are refused, and no event is forgotten for them.
        assert_eq!(counts(), (164, 100));
        let failed = |member: &mut Member| member.take_failure().is_some();
        assert!(!members[..64].iter_mut().any(failed));
        assert!(members[64..].iter_mut().all(failed));
        // Nobody has events forgotten who does not stay, nor more than one topic.
        members.truncate(54);
        assert_eq!(counts(), (154, 100));
        assert!(is_waiting(&mut members[0]));
        assert_eq!(counts(), (153, 99));
        assert!(is_waiting(&mut members[0]));
        assert!(members.iter_mut().all(is_waiting));
        assert_eq!(counts(), (100, 46));
        drop(members);
        assert_eq!(counts(), (46, 46));
    }

    /// The topic owes the room, and not the one who came first.
    #[test]
    fn who_is_in_a_topic_without_room_makes_it() {
        let scope: Arc<dyn ScopeValue> = Arc::new(());
        let topics = topics(SharedOptions::new(8, Lag::Skip).max_topics(2).replay());
        let send = |key| {
            let topic = topics.get(&key).ok().flatten().unwrap();
            topic.send(&mut Some(7_u8), &mut None).ok()
        };
        let keys = || {
            let mut keys = Vec::from_iter(topics.all().by_key.keys().copied());
            keys.sort_unstable();
            keys
        };
        assert_eq!([1, 2].map(send), [Some(0); 2]);
        let [first, mut second] = [(); 2].map(|()| topics.subscribe(&3, &scope));
        drop(first);
        assert_eq!(keys(), [1, 2, 3]);
        assert!(is_waiting(&mut second));
        assert_eq!(keys(), [2, 3]);
        // With an event, the topic stays without members, as any other one.
        let third = topics.subscribe(&4, &scope);
        assert_eq!(send(4), Some(1));
        drop(third);
        assert_eq!(keys(), [3, 4]);
        // Those that were to go for a topic have members, so there is no room for it.
        let mut new = topics.subscribe(&5, &scope);
        let mut old = topics.subscribe(&4, &scope);
        assert!(!is_waiting(&mut old));
        assert!(matches!(
            new.poll_next(&mut Context::from_waker(&noop_waker())),
            Poll::Ready(Some(Next::Failed(_)))
        ));
        assert_eq!(keys(), [3, 4]);
        // One that is closed owes nothing for another one of its key.
        drop(old);
        let mut closed = topics.subscribe(&5, &scope);
        assert!(topics.close_topic(&5));
        let same = topics.subscribe(&5, &scope);
        assert!(!is_waiting(&mut closed));
        assert_eq!(keys(), [3, 4, 5]);
        drop(same);
        assert_eq!(keys(), [3, 4]);
    }

    struct Woken(AtomicUsize);

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Each member that waits is woken once, and nobody is there twice.
    #[test]
    fn who_waits_is_woken() {
        let scope: Arc<dyn ScopeValue> = Arc::new(());
        let topics = topics(SharedOptions::new(8, Lag::Skip));
        let (topic, _) = topics.get_or_add(&1).unwrap();
        let woken = || Arc::new(Woken(AtomicUsize::new(0)));
        let join = || (topic.clone().joined(&scope), woken());
        let mut members: Vec<_> = (0..6).map(|_| join()).collect();
        let poll = |(member, woken): &mut (Option<Member>, Arc<Woken>)| {
            let waker = Waker::from(woken.clone());
            let next = member.as_mut().map(|member| {
                let mut cx = Context::from_waker(&waker);
                member.poll_next(&mut cx).is_pending()
            });
            assert_ne!(next, Some(false));
        };
        for _ in 0..3 {
            members.iter_mut().for_each(poll);
        }
        assert_eq!(topic.state().waiting.len(), 6);
        // Some of them go, one has another waker, and the place of one that is gone is taken.
        for gone in [5, 0, 2] {
            members[gone].0 = None;
        }
        members[3].1 = woken();
        poll(&mut members[3]);
        members.push(join());
        poll(&mut members[6]);
        assert_eq!(topic.state().waiting.len(), 4);
        for _ in 0..2 {
            assert_eq!(topic.send(&mut Some(7_u8), &mut None).ok(), Some(4));
        }
        let woken = members
            .iter()
            .map(|(_, woken)| woken.0.load(Ordering::Relaxed));
        assert_eq!(woken.collect::<Vec<_>>(), [0, 1, 0, 1, 1, 0, 1]);
        members.clear();
        assert_eq!(topic.state().waiting.capacity(), 0);
    }
}
