// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an application has of the shared subscriptions.

use std::{
    any::{Any, TypeId},
    error::Error,
    fmt::{self, Debug, Display, Formatter},
    hash::Hash,
    marker::PhantomData,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use super::{
    SharedStream,
    answers::Budget,
    delivery::Delivery,
    resolution::Spawner,
    topic::{Closed, DataFactory, Refused, ScopeValue, Settings, Topic, Topics},
};
use crate::{
    Data, ServerError,
    hash::{HashMap, HashState},
    registry::UnsharedBy,
    runtime::{Spawn, Timer},
};

/// The scope of all who subscribe without one.
static NO_SCOPE: LazyLock<Arc<dyn ScopeValue>> = LazyLock::new(|| Arc::new(()));

/// What becomes of a subscriber that is so far behind that the oldest event it has not got is
/// no longer kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lag {
    /// It goes on with the oldest event that is kept, and does not get those before.
    Skip,
    /// Its subscription ends with an error whose code is
    /// [`SubscriptionLagged`](crate::ErrorCode::SubscriptionLagged). The client can subscribe
    /// again.
    End,
}

/// What a [`SharedEvents`] or a [`SharedTopics`] keeps to.
///
/// `T` is the type of the events, which the hub that takes the options says.
#[must_use]
pub struct SharedOptions<T> {
    capacity: usize,
    lag: Lag,
    delivery: Delivery<T>,
    min_interval: Duration,
    replay: bool,
    distinct: bool,
    report_skipped: bool,
    max_bytes: usize,
    max_total_bytes: Option<usize>,
    max_groups: usize,
    max_scopes: usize,
    max_topics: usize,
    factories: HashMap<TypeId, DataFactory>,
}

impl<T> SharedOptions<T> {
    /// Keeps up to `capacity` events of a topic that some subscriber has yet to take, and does
    /// as `lag` says with a subscriber that needs older ones. A capacity of 0 is 1. No memory
    /// is reserved.
    ///
    /// The answers are kept with their events, for as long as someone of their group has yet to
    /// take them. See [`max_bytes`](Self::max_bytes) for how many of these.
    pub fn new(capacity: usize, lag: Lag) -> Self {
        Self {
            capacity: capacity.max(1),
            lag,
            delivery: Delivery::Every,
            min_interval: Duration::ZERO,
            replay: false,
            distinct: false,
            report_skipped: false,
            max_bytes: 64 * 1024 * 1024,
            max_total_bytes: None,
            max_groups: 64,
            max_scopes: 10_000,
            max_topics: 10_000,
            factories: HashMap::default(),
        }
    }

    /// Which events a subscriber gets that is slower than they are sent. The default is
    /// [`Delivery::Every`].
    pub fn delivery(mut self, delivery: Delivery<T>) -> Self {
        self.delivery = delivery;
        self
    }

    /// Sends subscribers at most one event in an interval, or one for each key with
    /// [`Delivery::latest_by_key`]. The default of 0 sends all of them at once.
    ///
    /// The first event goes out as it is sent. Of those that come within the interval after it,
    /// the newest goes out when the interval is over, and then the next one starts. Those
    /// before it are neither resolved nor kept. The last event of all goes out, with three
    /// exceptions: if [`NotSent::TooManyKeys`] gave it back, if the last subscriber leaves while
    /// it is held and there is no [`replay`](Self::replay), and if the program ends before the
    /// interval does.
    ///
    /// The timer of the hub waits for it, in a task that the spawner of the hub starts. An
    /// interval is by the [clock of the timer](crate::runtime::Timer::now). A topic has one task
    /// while an event is held back. If the spawner refuses the task or drops it, the
    /// events that are held go out at once. So they do when the hub is closed. Without
    /// subscribers they are dropped, unless there is a [`replay`](Self::replay).
    ///
    /// A topic knows the intervals of as many keys as `max_keys` of
    /// [`Delivery::latest_by_key`]. If there is one more, the event is not sent, see
    /// [`NotSent::TooManyKeys`].
    pub const fn min_interval(mut self, interval: Duration) -> Self {
        self.min_interval = interval;
        self
    }

    /// Keeps the newest event of a topic for those who subscribe later, or that of each key
    /// with [`Delivery::latest_by_key`]. It is the first that a new subscriber gets, before the
    /// events that are sent after it came. None is lost between them, and none comes twice.
    ///
    /// With an [interval](Self::min_interval) this is the newest event that went out, and not
    /// one that is held back. It is resolved for the new subscriber as any other, or not again
    /// if its group is there and has the answer already.
    ///
    /// So an event is kept also if there are no subscribers when it is sent. A [`SharedTopics`]
    /// then has a topic for each key that an event was sent to. These count for
    /// [`max_topics`](Self::max_topics) too. If there are as many, the one without subscribers
    /// that was not used for the longest time is forgotten with its events, and if all have
    /// subscribers, an event for another key is not kept. So clients that subscribe to many keys
    /// can have events forgotten, see there.
    pub const fn replay(mut self) -> Self {
        self.replay = true;
        self
    }

    /// Does not send a subscriber the same answer twice in a row, or twice in a row for a key
    /// with [`Delivery::latest_by_key`].
    ///
    /// The `data` of the two is compared, byte by byte, and not what extensions put beside it.
    /// An answer with errors is always sent, and so is the one after it. Events that a client
    /// has asked for by their numbers or times always differ.
    ///
    /// For this a subscriber keeps a link to the answer that it was sent last, which is there
    /// once for a group, and that of up to `max_keys` keys. These answers, and 150 bytes for each
    /// key, count for [`max_total_bytes`](Self::max_total_bytes), where the text of a group counts
    /// once. One subscriber has at most [`max_bytes`](Self::max_bytes) of them, for which each
    /// counts in full. If they are longer, it forgets the oldest, and the next answer in that place
    /// is sent in any case. Whatever others remember, it forgets none while it has no more than an
    /// equal part of `max_total_bytes`. A text that a group remembers gives room only once all of
    /// its members forgot it. So if it is they who have the most, one answer too many can have
    /// each of them sent an answer that it had already.
    ///
    /// **Each field that returns a stream of the hub needs `#[graphql(shared)]` with this**, or
    /// `SubscriptionField::shared` of a dynamic schema. It holds there also if the subscriber
    /// resolves the events itself. A stream that is read elsewhere has no answers that could be
    /// compared. So that this is not left unseen, it has only an error, with the code
    /// [`SubscriptionNotShared`](crate::ErrorCode::SubscriptionNotShared), also if the
    /// application reads it itself. Such a reader needs a hub without this option.
    pub const fn distinct(mut self) -> Self {
        self.distinct = true;
        self
    }

    /// Tells a client how many events it was not sent since its last answer. If there were any,
    /// the next answer has this in its `extensions`, with only the causes that there were:
    ///
    /// ```json
    /// {
    ///   "skippedEvents": [
    ///     { "count": 3, "cause": "LAGGED" },
    ///     { "count": 12, "cause": "CONFLATED" },
    ///     { "count": 5, "cause": "PACED" }
    ///   ]
    /// }
    /// ```
    ///
    /// `LAGGED` are those that were no longer kept when the subscriber came to them, see
    /// [`Lag::Skip`]. If a subscriber has lost more keys than `max_keys`, this can be more than
    /// there were, as some of those that were replaced are among them, and never less. `CONFLATED`
    /// are those for which it got a newer one, see [`Delivery`], and
    /// `PACED` are those that were replaced within an [interval](Self::min_interval).
    ///
    /// What was replaced, or let go of, before the client subscribed does not count. An event
    /// that is held back at that time and replaced after it does. An answer that is not sent as
    /// it is the [same](Self::distinct) does not count.
    ///
    /// Without this option, an answer says nothing of it, but [`SharedStats`] counts them.
    ///
    /// **Each field that returns a stream of the hub needs `#[graphql(shared)]` with this**, as
    /// for [`distinct`](Self::distinct). A stream that is read elsewhere has only an error, with
    /// the code [`SubscriptionNotShared`](crate::ErrorCode::SubscriptionNotShared).
    pub const fn report_skipped(mut self) -> Self {
        self.report_skipped = true;
        self
    }

    /// How long the answers may be together that a topic keeps for subscribers that have yet to
    /// take them, in bytes of JSON. The default is 64 MiB. No memory is reserved.
    ///
    /// If they are longer, the topic lets go of answers, and never of an event: how many events
    /// there are is up to the capacity, or to the `max_keys` of [`Delivery::latest_by_key`]. A
    /// subscriber that comes to an event whose answer is gone has it resolved once more, together
    /// with those of its group that come to it at the same time. So a resolver may run more than
    /// once for a group, but not more often than once for each of its members.
    ///
    /// The groups of a topic share the room. It is the group with the most in it that loses its
    /// oldest answer. With `n` groups, one that has no more than an `n`th of the room loses
    /// none, whatever the others ask for. An answer that is longer than all of the room is given
    /// to those who wait for it, and not kept.
    ///
    /// All topics together have at most [`max_total_bytes`](Self::max_total_bytes).
    pub const fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }

    /// How long the answers may be that all topics of a hub keep, with those that subscribers
    /// remember for [`distinct`](Self::distinct), in bytes of JSON. An answer that is there for
    /// both counts twice. The default is four times [`max_bytes`](Self::max_bytes), so 256 MiB
    /// unless that is set. No memory is reserved.
    ///
    /// The topics, and the subscribers with what they remember, share the room as the groups of a
    /// topic share [`max_bytes`](Self::max_bytes). If there is too much, it is the one with the
    /// most that loses its oldest answer, whoever has the new one. So with `n` of them, one that
    /// has no more than an `n`th of the room loses none for the others, and nobody is without room
    /// as others were there first. An answer that is longer than all of the room is not kept.
    /// [`SharedStats::answer_bytes`] says how much there is, and
    /// [`SharedStats::answers_refused`] how often there was no room.
    ///
    /// **The room is shared among these holders, and not among clients.** With
    /// [`distinct`](Self::distinct) each subscription of a client is one of them, as is each topic
    /// that it is in, so one client with many of them can have many parts of the room. Others then
    /// have answers go sooner: no event is lost, but it may be resolved again for a slow
    /// subscriber, or an answer sent again. So bound how many subscriptions a person can have.
    ///
    /// An answer that is being sent, or that a subscriber waits for, does not count: that is
    /// bounded by the limits of each connection. Nor do the events themselves, which are the
    /// application's.
    pub const fn max_total_bytes(mut self, bytes: usize) -> Self {
        self.max_total_bytes = Some(bytes);
        self
    }

    /// How many groups a topic may have in one scope. Subscribers beyond them resolve each
    /// event themselves, until there is a group for them or room for one. The default is 64.
    ///
    /// Clients make groups, with documents and variables that differ. This is how much work
    /// and memory they can make the topic share out. A WebSocket connection that is in an eighth of
    /// so many groups of a topic, rounded up and in all scopes together, is in no other one there,
    /// whoever made it: its other subscriptions resolve each event themselves. What it has left
    /// does not count. The same is so for a client of [`SharedStream::for_client`].
    ///
    /// **So eight clients can take all of the groups**, each with an eighth of them. Whoever
    /// subscribes after that with another query resolves each event alone until one of these is
    /// gone. If a person can open as many connections as they like, that is one person. So bound
    /// the connections of a person, and say who it is with [`SharedStream::for_client`] and a key
    /// that comes from signing in, over WebSockets too: then the limit is one for all of their
    /// connections.
    pub const fn max_groups(mut self, groups: usize) -> Self {
        self.max_groups = groups;
        self
    }

    /// How many scopes with groups a topic may have. Subscribers of other scopes resolve each
    /// event themselves, as those beyond [`max_groups`](Self::max_groups). The default is
    /// 10,000.
    pub const fn max_scopes(mut self, scopes: usize) -> Self {
        self.max_scopes = scopes;
        self
    }

    /// How many topics a [`SharedTopics`] may have. The default is 10,000. These are the ones
    /// with subscribers, and with [`replay`](Self::replay) also those that keep events for later
    /// subscribers. If there are as many, one without subscribers makes room for another. If all
    /// have some, a subscription to another one fails with the code
    /// [`TooManySubscriptionTopics`](crate::ErrorCode::TooManySubscriptionTopics).
    ///
    /// A client can often subscribe to a topic that nobody sends anything to, and it counts as
    /// well. It is gone with its last subscriber. A WebSocket connection can be in a 32nd of so
    /// many topics, rounded up, or in 16 if that is more. Its subscriptions to any other topic fail
    /// with the same code, for a field with `#[graphql(shared)]`, also if others are in that topic.
    /// What it has left does not count. **So this bounds how many keys one client can follow at
    /// once**, which is 313 by default: set it for the clients that follow the most.
    ///
    /// A subscription that is refused has no topic forgotten, and any other one has one forgotten
    /// at most. Whether it is refused is known once it says who it is for, or at the latest when
    /// its stream is first asked for an event. Up to 64 topics more can be there for those of which
    /// it is not known yet, and any other subscription without room is refused until then. If the
    /// topics that were to go for them have subscribers again by then, they are refused too.
    ///
    /// **So 32 clients can take all of the topics.** As with [`max_groups`](Self::max_groups), a
    /// person with as many connections is as many clients, unless [`SharedStream::for_client`] says
    /// that they are one.
    ///
    /// **A client that subscribes over plain HTTP is not known to the hub**, so nothing keeps it
    /// from taking all of the topics, nor from having those without subscribers make room. Say
    /// who it is with [`SharedStream::for_client`], and bound the requests of a client in front
    /// of the server, or do not let anyone subscribe to a key that does not exist.
    ///
    /// The events of all these topics can be there at once: up to the capacity in each, or up to
    /// `max_keys` with [`Delivery::latest_by_key`]. Only the answers have a bound for all of the
    /// hub, see [`max_total_bytes`](Self::max_total_bytes). So for long events, or for many keys,
    /// this is the number to set.
    pub const fn max_topics(mut self, topics: usize) -> Self {
        self.max_topics = topics;
        self
    }

    /// Makes data for each resolution of an event, such as a
    /// [`DataLoader`](https://docs.rs/graphql-turbo/latest/graphql_turbo/dataloader/struct.DataLoader.html).
    /// It is for the groups whose scope has the type `S`, which is `()` for
    /// [`SharedEvents::subscribe`]. There is one for each type; the last one counts.
    ///
    /// The scope is there as data too, without this.
    ///
    /// A subscriber that resolves an event itself has this data as well, before that of its
    /// request.
    pub fn data<S, F>(mut self, make: F) -> Self
    where
        S: Clone + Eq + Hash + Send + Sync + 'static,
        F: Fn(&S) -> Data + Send + Sync + 'static,
    {
        let make = move |scope: &dyn ScopeValue| {
            let scope: &dyn Any = scope;
            scope.downcast_ref().map(&make).unwrap_or_default()
        };
        self.factories.insert(TypeId::of::<S>(), Arc::new(make));
        self
    }

    fn total_bytes(&self) -> usize {
        self.max_total_bytes
            .unwrap_or_else(|| self.max_bytes.saturating_mul(4))
    }

    pub(super) fn settings(self, spawner: Spawner, timer: Arc<dyn Timer>) -> (Settings, usize) {
        let budget = Budget::new(self.total_bytes());
        let settings = Settings {
            capacity: self.capacity,
            lag: self.lag,
            mode: self.delivery.into_mode(),
            min_interval: Some(self.min_interval).filter(|interval| !interval.is_zero()),
            replay: self.replay,
            distinct: self.distinct,
            notice: self.report_skipped,
            max_bytes: self.max_bytes,
            budget,
            max_groups: self.max_groups,
            max_scopes: self.max_scopes,
            counts: Arc::default(),
            hashes: HashState::default(),
            factories: Arc::new(self.factories),
            spawner,
            timer,
        };
        (settings, self.max_topics)
    }
}

impl<T> Clone for SharedOptions<T> {
    fn clone(&self) -> Self {
        Self {
            delivery: self.delivery.clone(),
            factories: self.factories.clone(),
            ..*self
        }
    }
}

impl<T> Debug for SharedOptions<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedOptions")
            .field("capacity", &self.capacity)
            .field("lag", &self.lag)
            .field("delivery", &self.delivery)
            .field("min_interval", &self.min_interval)
            .field("replay", &self.replay)
            .field("distinct", &self.distinct)
            .field("report_skipped", &self.report_skipped)
            .field("max_bytes", &self.max_bytes)
            .field("max_total_bytes", &self.total_bytes())
            .field("max_groups", &self.max_groups)
            .field("max_scopes", &self.max_scopes)
            .field("max_topics", &self.max_topics)
            .finish_non_exhaustive()
    }
}

/// That an event was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    subscribers: usize,
}

impl Sent {
    /// How many subscribers the event is for, which is how many there were. One that leaves,
    /// or that is too far behind, does not get it after all. If the event is held back for
    /// [`SharedOptions::min_interval`], a newer one may still replace it.
    #[must_use]
    pub const fn subscribers(self) -> usize {
        self.subscribers
    }
}

/// What a hub has at the moment, for the metrics of an application.
///
/// To read it takes no lock, and the numbers are not all of the same instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SharedStats {
    /// How many topics have subscribers. It is 1 at most for a [`SharedEvents`].
    pub topics: usize,
    /// How many groups there are, for each of which an event is resolved once.
    pub groups: usize,
    /// How many subscribers there are.
    pub members: usize,
    /// How many of these are in no group, and so have each event resolved for them alone. The
    /// streams that are not returned by a field with `#[graphql(shared)]` are among them. If
    /// it is large, `Schema::check_shared_subscription` says whether it is what they ask for.
    /// If not, there are too many groups or scopes.
    pub members_alone: usize,
    /// How many events were not there any more when a subscriber came to them, counted for
    /// each subscriber since the hub was made. See [`Lag`]. With [`Delivery::latest_by_key`]
    /// these are only the newest ones of a key.
    pub events_lagged: u64,
    /// How many events were not sent to a subscriber as a newer one had come before it was
    /// ready for them, counted for each subscriber since the hub was made. See [`Delivery`].
    pub events_conflated: u64,
    /// How many events were replaced by a newer one within an interval, before they were sent
    /// to anybody. Each is counted once. See [`SharedOptions::min_interval`].
    pub events_paced: u64,
    /// How long the answers are that count for [`SharedOptions::max_total_bytes`].
    pub answer_bytes: usize,
    /// How often there was no room for an answer since the hub was made: it was not kept for
    /// slow subscribers, or a subscriber does not remember it for [`SharedOptions::distinct`]. If
    /// this goes up, events are resolved more than once, or an answer is sent that is the same.
    pub answers_refused: u64,
}

impl SharedStats {
    fn new(Settings { counts, budget, .. }: &Settings) -> Self {
        let of = |count: &AtomicUsize| count.load(Ordering::Relaxed);
        Self {
            topics: of(&counts.topics),
            groups: of(&counts.groups),
            members: of(&counts.members),
            members_alone: of(&counts.alone),
            events_lagged: counts.lagged.load(Ordering::Relaxed),
            events_conflated: counts.conflated.load(Ordering::Relaxed),
            events_paced: counts.paced.load(Ordering::Relaxed),
            answer_bytes: budget.bytes(),
            answers_refused: budget.refused(),
        }
    }
}

/// Why an event was not sent, with the event.
#[non_exhaustive]
pub enum NotSent<T> {
    /// The hub is closed.
    Closed(T),
    /// There were events of as many other keys within the last
    /// [interval](SharedOptions::min_interval) as [`Delivery::latest_by_key`] allows, and there
    /// was none of this one. Nobody gets the event. It can be sent again later.
    TooManyKeys(T),
}

impl<T> NotSent<T> {
    /// The event.
    #[must_use]
    pub fn into_event(self) -> T {
        match self {
            Self::Closed(event) | Self::TooManyKeys(event) => event,
        }
    }
}

impl<T> Debug for NotSent<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Closed(_) => "Closed",
            Self::TooManyKeys(_) => "TooManyKeys",
        };
        f.debug_tuple(name).finish_non_exhaustive()
    }
}

impl<T> Display for NotSent<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Closed(_) => "the hub is closed",
            Self::TooManyKeys(_) => "there are events of too many keys within the interval",
        })
    }
}

impl<T> Error for NotSent<T> {}

/// Events of one topic for any number of subscribers.
///
/// Its clones are the same hub. The streams of the subscribers end, once they have what was
/// sent, after [`close`](Self::close) or when the last clone is dropped. If a schema has a
/// clone, as with a hub in its subscription root, that is not before the last subscriber is
/// gone, as each of them has the schema: such a hub has to be closed. See the
/// [module](super) for what is shared.
pub struct SharedEvents<T> {
    hub: Arc<Hub>,
    events: PhantomData<fn(T)>,
}

/// Closes the topic when the last handle is gone.
struct Hub(Arc<Topic>);

impl Drop for Hub {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl<T: Send + Sync + 'static> SharedEvents<T> {
    /// A hub that keeps to these options.
    ///
    /// Each event that is resolved for a group runs on a task that the spawner starts, such as
    /// a [`TokioSpawner`](https://docs.rs/graphql-turbo/latest/graphql_turbo/runtime/struct.TokioSpawner.html),
    /// as with a `DataLoader`. If it refuses the task or drops it, the subscribers get an error
    /// with the code [`SharedEventFailed`](crate::ErrorCode::SharedEventFailed) for this event.
    ///
    /// The timer, such as a `TokioTimer`, is for [`SharedOptions::min_interval`]. Without that
    /// nothing waits for it.
    #[must_use]
    pub fn new<S, TR>(spawner: S, timer: TR, options: SharedOptions<T>) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        let (settings, _) = options.settings(Arc::new(spawner), Arc::new(timer));
        Self {
            hub: Arc::new(Hub(Topic::new(settings, None))),
            events: PhantomData,
        }
    }

    /// Sends an event to all who have subscribed so far, and says how many these are. It waits
    /// for none of them, and without subscribers it only drops the event, unless the hub has a
    /// [`replay`](SharedOptions::replay).
    ///
    /// # Errors
    ///
    /// The hub is closed, or the event has one key too many. The error has the event.
    pub fn send(&self, event: T) -> Result<Sent, NotSent<T>> {
        let mut event = Some(event);
        let sent = self.hub.0.send(&mut event, &mut None);
        outcome(sent, event)
    }

    /// Ends the streams of all subscribers, once they have what was sent so far. After this
    /// nothing can be sent, and a subscription fails with the code
    /// [`SubscriptionClosed`](crate::ErrorCode::SubscriptionClosed).
    pub fn close(&self) {
        self.hub.0.close();
    }

    /// How many subscribers and groups there are.
    #[must_use]
    pub fn stats(&self) -> SharedStats {
        SharedStats::new(self.hub.0.settings())
    }

    /// Subscribes. All subscribers that ask for the same have their answers together.
    pub fn subscribe(&self) -> SharedStream<T> {
        SharedStream::new(self.hub.0.clone().subscribe(&NO_SCOPE))
    }

    /// Subscribes, and has answers together only with subscribers of the same scope. Resolvers
    /// find the scope as data.
    ///
    /// Scopes are compared and hashed while the hub is locked. So the `Eq` and `Hash` of a scope
    /// must not use the hub, nor wait for anything.
    pub fn subscribe_scoped<S>(&self, scope: S) -> SharedStream<T>
    where
        S: Clone + Eq + Hash + Send + Sync + 'static,
    {
        SharedStream::new(self.hub.0.clone().subscribe(&(Arc::new(scope) as _)))
    }
}

/// The event is there if it was refused.
fn outcome<T>(sent: Result<usize, Refused>, event: Option<T>) -> Result<Sent, NotSent<T>> {
    match (sent, event) {
        (Err(Refused::Closed | Refused::Gone), Some(event)) => Err(NotSent::Closed(event)),
        (Err(Refused::TooManyKeys), Some(event)) => Err(NotSent::TooManyKeys(event)),
        (sent, _) => Ok(Sent {
            subscribers: sent.unwrap_or_default(),
        }),
    }
}

impl<T> Clone for SharedEvents<T> {
    fn clone(&self) -> Self {
        Self {
            hub: self.hub.clone(),
            events: PhantomData,
        }
    }
}

impl<T> Debug for SharedEvents<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedEvents").finish_non_exhaustive()
    }
}

/// Events of many topics, each of which has a key.
///
/// There is something for a key only while it has subscribers, or events that are kept for
/// those who come later, see [`SharedOptions::replay`]. Its clones are the same
/// topics. The streams of the subscribers end as those of a [`SharedEvents`] do. Topics that a
/// schema has a clone of have to be closed for that, with [`close`](Self::close), or one of
/// them with [`close_topic`](Self::close_topic). See the [module](super) for what is shared.
///
/// Keys are compared, hashed and copied while all of the topics are locked. So the `Eq`, `Hash`
/// and `Clone` of a key must not use the topics, nor wait for anything.
pub struct SharedTopics<K, T> {
    topics: Arc<Handle<K>>,
    events: PhantomData<fn(T)>,
}

/// Closes the topics when the last handle is gone.
struct Handle<K>(Arc<Topics<K>>);

impl<K> Drop for Handle<K> {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl<K, T> SharedTopics<K, T>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    T: Send + Sync + 'static,
{
    /// Topics that each keep to these options. The spawner and the timer are those of
    /// [`SharedEvents::new`].
    #[must_use]
    pub fn new<S, TR>(spawner: S, timer: TR, options: SharedOptions<T>) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        let (settings, max_topics) = options.settings(Arc::new(spawner), Arc::new(timer));
        Self {
            topics: Arc::new(Handle(Arc::new(Topics::new(settings, max_topics)))),
            events: PhantomData,
        }
    }

    /// Sends an event to all who have subscribed to the key so far, and says how many these
    /// are. It waits for none of them, and without subscribers it only drops the event, unless
    /// the topics have a [`replay`](SharedOptions::replay).
    ///
    /// # Errors
    ///
    /// All of the topics are closed, also if that was done while the event was sent, or the event
    /// has one key too many of [`Delivery::latest_by_key`]. The error has the event.
    pub fn send(&self, key: &K, event: T) -> Result<Sent, NotSent<T>> {
        let (mut event, mut of_event) = (Some(event), None);
        loop {
            let sent = match self.topics.0.get(key) {
                Err(Closed) => Err(Refused::Closed),
                Ok(None) => Ok(0),
                Ok(Some(topic)) => match topic.send(&mut event, &mut of_event) {
                    // Its last subscriber left after it was found. There may be another one.
                    Err(Refused::Gone) => continue,
                    // Only this one was, by `close_topic`. To whom it was sent is over. If all
                    // are closed, that is said before the first of them is.
                    Err(Refused::Closed) if !self.topics.0.is_closed() => Ok(0),
                    sent => sent,
                },
            };
            return outcome(sent, event);
        }
    }

    /// Ends the streams of all subscribers, once they have what was sent so far. After this
    /// nothing can be sent, and a subscription fails with the code
    /// [`SubscriptionClosed`](crate::ErrorCode::SubscriptionClosed).
    pub fn close(&self) {
        self.topics.0.close();
    }

    /// Ends the streams of those who have subscribed to the key, once they have what was sent
    /// so far. The key can be used again: whoever subscribes to it next waits for new events,
    /// as those that [`SharedOptions::replay`] kept are forgotten too. Returns whether there
    /// were subscribers.
    pub fn close_topic(&self, key: &K) -> bool {
        self.topics.0.close_topic(key)
    }

    /// How many subscribers, groups and topics there are.
    #[must_use]
    pub fn stats(&self) -> SharedStats {
        SharedStats::new(self.topics.0.settings())
    }

    /// Subscribes to a key. All subscribers that ask for the same have their answers together.
    ///
    /// If there are too many topics, see [`SharedOptions::max_topics`], the stream has only an
    /// error. A field with `#[graphql(shared)]` fails with it before the subscription starts.
    pub fn subscribe(&self, key: &K) -> SharedStream<T> {
        SharedStream::new(self.topics.0.subscribe(key, &NO_SCOPE))
    }

    /// Subscribes to a key, and has answers together only with subscribers of the same scope.
    /// Resolvers find the scope as data. As with the key, to compare or hash a scope must not
    /// use the topics.
    pub fn subscribe_scoped<S>(&self, key: &K, scope: S) -> SharedStream<T>
    where
        S: Clone + Eq + Hash + Send + Sync + 'static,
    {
        SharedStream::new(self.topics.0.subscribe(key, &(Arc::new(scope) as _)))
    }
}

impl<K, T> Clone for SharedTopics<K, T> {
    fn clone(&self) -> Self {
        Self {
            topics: self.topics.clone(),
            events: PhantomData,
        }
    }
}

impl<K, T> Debug for SharedTopics<K, T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedTopics").finish_non_exhaustive()
    }
}

/// Why the subscribers with a document would each resolve the events themselves, see
/// `Schema::check_shared_subscription`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum NotShared {
    /// The request does not get as far as to subscribe, with these errors.
    Refused(Vec<ServerError>),
    /// It is not a subscription with one field.
    NoSubscription,
    /// The field of the subscription has no `#[graphql(shared)]`.
    #[non_exhaustive]
    FieldNotShared {
        /// Such as `Subscription.field`.
        field: String,
    },
    /// An extension of the schema has not said that events may be shared, see
    /// [`ExtensionFactory::event_sharing`](crate::extensions::ExtensionFactory::event_sharing).
    #[non_exhaustive]
    Extension {
        /// The type that was given to the builder of the schema.
        name: &'static str,
    },
    /// The document is not one that others may have too: an extension replaced it.
    DocumentNotKept,
    /// The request came with files.
    HasUploads,
    /// This field of the selection may be another for each subscriber.
    #[non_exhaustive]
    PerSubscriber {
        /// Such as `Type.field`.
        field: String,
        /// What makes it so.
        cause: PerSubscriberCause,
    },
    /// The schema has no such field, which only a schema without the checks of the
    /// specification gets to.
    #[non_exhaustive]
    UnknownField {
        /// Such as `Type.field`.
        field: String,
    },
}

/// What makes a field another for each subscriber.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PerSubscriberCause {
    /// It or its type is marked with `shared = false`.
    Marked,
    /// It or its type has a guard, which is asked with the data of the subscriber.
    Guard,
    /// It can take an input object that has a field with a guard.
    GuardedInput,
    /// The query has a directive on it that may change what it is.
    #[non_exhaustive]
    Directive {
        /// Its name.
        name: String,
    },
}

impl From<UnsharedBy> for PerSubscriberCause {
    fn from(by: UnsharedBy) -> Self {
        match by {
            UnsharedBy::Mark => Self::Marked,
            UnsharedBy::Guard => Self::Guard,
            UnsharedBy::GuardedInput => Self::GuardedInput,
        }
    }
}

impl Display for PerSubscriberCause {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Marked => f.write_str("it is marked with `shared = false`"),
            Self::Guard => f.write_str("it has a guard"),
            Self::GuardedInput => f.write_str("it can take an input with a guard"),
            Self::Directive { name } => write!(f, "it has the directive `@{name}`"),
        }
    }
}

impl Display for NotShared {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(errors) => {
                f.write_str("the request is refused")?;
                match errors.first() {
                    Some(err) => write!(f, ": {err}"),
                    None => Ok(()),
                }
            }
            Self::NoSubscription => f.write_str("it is not a subscription with one field"),
            Self::FieldNotShared { field } => {
                write!(f, "the field `{field}` has no `#[graphql(shared)]`")
            }
            Self::Extension { name } => write!(
                f,
                "the extension `{name}` does not say that events may be shared"
            ),
            Self::DocumentNotKept => f.write_str("the document is not kept for others"),
            Self::HasUploads => f.write_str("the request has files"),
            Self::PerSubscriber { field, cause } => write!(
                f,
                "the field `{field}` is not the same for all subscribers: {cause}"
            ),
            Self::UnknownField { field } => write!(f, "there is no field `{field}`"),
        }
    }
}

impl Error for NotShared {}
