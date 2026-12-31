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
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use super::{
    SharedStream,
    resolution::Spawner,
    topic::{Closed, Counts, DataFactory, ScopeValue, Settings, Topic, Topics},
};
use crate::{
    Data, ServerError,
    hash::{HashMap, HashState},
    registry::UnsharedBy,
    runtime::{Spawn, Timer},
};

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
    max_bytes: usize,
    max_groups: usize,
    max_scopes: usize,
    max_topics: usize,
    factories: HashMap<TypeId, DataFactory>,
    events: PhantomData<fn(T)>,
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
            max_bytes: 64 * 1024 * 1024,
            max_groups: 64,
            max_scopes: 10_000,
            max_topics: 10_000,
            factories: HashMap::default(),
            events: PhantomData,
        }
    }

    /// How long the answers may be together that a topic keeps for subscribers that have yet to
    /// take them, in bytes of JSON. The default is 64 MiB. No memory is reserved.
    ///
    /// If they are longer, the topic lets go of its oldest events, and [`Lag`] says what becomes
    /// of the subscribers that needed them. The last event is always kept, with an answer for
    /// each group, so this alone can be longer. The events themselves are not counted, only by
    /// the capacity.
    pub const fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }

    /// How many groups a topic may have in one scope. Subscribers beyond them resolve each
    /// event themselves, until there is a group for them or room for one. The default is 64.
    ///
    /// Clients make groups, with documents and variables that differ. This is how much work
    /// and memory they can make the topic share out. One WebSocket connection makes at most an
    /// eighth of these groups in a topic, rounded up, in all scopes together. It can be in any
    /// number that others made.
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

    /// How many topics with subscribers a [`SharedTopics`] may have. A subscription to
    /// another one fails with the code
    /// [`TooManySubscriptionTopics`](crate::ErrorCode::TooManySubscriptionTopics). The default
    /// is 10,000.
    ///
    /// A client can often subscribe to a topic that nobody sends anything to, and it counts as
    /// well. It is gone with its last subscriber. Of the topics that are there, one WebSocket
    /// connection may have made a 32nd, rounded up, or 16 if that is more. Beyond that its
    /// subscriptions to a field with `#[graphql(shared)]` fail with the same code.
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

    fn settings(self, spawner: Spawner, timer: Arc<dyn Timer>) -> (Settings, usize) {
        let settings = Settings {
            capacity: self.capacity,
            lag: self.lag,
            max_bytes: self.max_bytes,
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
            .field("max_bytes", &self.max_bytes)
            .field("max_groups", &self.max_groups)
            .field("max_scopes", &self.max_scopes)
            .field("max_topics", &self.max_topics)
            .finish_non_exhaustive()
    }
}

/// What became of an event that was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    subscribers: usize,
}

impl Delivery {
    /// How many subscribers the event is for, which is how many there were. One that leaves,
    /// or that is too far behind, does not get it after all.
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
    /// each subscriber since the hub was made. See [`Lag`].
    pub events_lagged: u64,
}

impl SharedStats {
    fn new(counts: &Counts) -> Self {
        let of = |count: &AtomicUsize| count.load(Ordering::Relaxed);
        Self {
            topics: of(&counts.topics),
            groups: of(&counts.groups),
            members: of(&counts.members),
            members_alone: of(&counts.alone),
            events_lagged: counts.lagged.load(Ordering::Relaxed),
        }
    }
}

/// The event was not sent, as the hub is closed.
pub struct HubClosed<T> {
    event: T,
}

impl<T> HubClosed<T> {
    /// The event.
    #[must_use]
    pub fn into_event(self) -> T {
        self.event
    }
}

impl<T> Debug for HubClosed<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubClosed").finish_non_exhaustive()
    }
}

impl<T> Display for HubClosed<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("the hub is closed")
    }
}

impl<T> Error for HubClosed<T> {}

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
    /// The timer, such as a `TokioTimer`, is for options that hold an event back for a time.
    /// There are none so far, so nothing waits for it today.
    #[must_use]
    pub fn new<S, TR>(spawner: S, timer: TR, options: SharedOptions<T>) -> Self
    where
        S: Spawn + Send + Sync + 'static,
        TR: Timer,
    {
        let (settings, _) = options.settings(Arc::new(spawner), Arc::new(timer));
        Self {
            hub: Arc::new(Hub(Arc::new(Topic::new(settings, None)))),
            events: PhantomData,
        }
    }

    /// Sends an event to all who have subscribed so far, and says how many these are. It waits
    /// for none of them, and without subscribers it only drops the event.
    ///
    /// # Errors
    ///
    /// The hub is closed. The error has the event.
    pub fn send(&self, event: T) -> Result<Delivery, HubClosed<T>> {
        send(&self.hub.0, event)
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
        SharedStats::new(self.hub.0.counts())
    }

    /// Subscribes. All subscribers that ask for the same have their answers together.
    pub fn subscribe(&self) -> SharedStream<T> {
        self.subscribe_scoped(())
    }

    /// Subscribes, and has answers together only with subscribers of the same scope. Resolvers
    /// find the scope as data.
    pub fn subscribe_scoped<S>(&self, scope: S) -> SharedStream<T>
    where
        S: Clone + Eq + Hash + Send + Sync + 'static,
    {
        SharedStream::new(self.hub.0.clone().subscribe(Arc::new(scope)))
    }
}

fn send<T: Send + Sync + 'static>(topic: &Topic, event: T) -> Result<Delivery, HubClosed<T>> {
    let mut event = Some(event);
    let sent = topic.send(&mut || Some(Arc::new(event.take()?)));
    match (sent, event) {
        (None, Some(event)) => Err(HubClosed { event }),
        (sent, _) => Ok(Delivery {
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
/// There is something for a key only while it has subscribers. Its clones are the same
/// topics. The streams of the subscribers end as those of a [`SharedEvents`] do. Topics that a
/// schema has a clone of have to be closed for that, with [`close`](Self::close), or one of
/// them with [`close_topic`](Self::close_topic). See the [module](super) for what is shared.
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
    /// are. It waits for none of them, and without subscribers it only drops the event.
    ///
    /// # Errors
    ///
    /// All of the topics are closed. The error has the event.
    pub fn send(&self, key: &K, event: T) -> Result<Delivery, HubClosed<T>> {
        let nobody = Delivery { subscribers: 0 };
        match self.topics.0.get(key) {
            Err(Closed) => Err(HubClosed { event }),
            Ok(None) => Ok(nobody),
            // Only this topic can have been closed meanwhile, which nobody is subscribed to.
            Ok(Some(topic)) => Ok(send(&topic, event).unwrap_or(nobody)),
        }
    }

    /// Ends the streams of all subscribers, once they have what was sent so far. After this
    /// nothing can be sent, and a subscription fails with the code
    /// [`SubscriptionClosed`](crate::ErrorCode::SubscriptionClosed).
    pub fn close(&self) {
        self.topics.0.close();
    }

    /// Ends the streams of those who have subscribed to the key, once they have what was sent
    /// so far. The key can be used again: whoever subscribes to it next waits for new events.
    /// Returns whether there were subscribers.
    pub fn close_topic(&self, key: &K) -> bool {
        self.topics.0.close_topic(key)
    }

    /// How many subscribers, groups and topics there are.
    #[must_use]
    pub fn stats(&self) -> SharedStats {
        SharedStats::new(self.topics.0.counts())
    }

    /// Subscribes to a key. All subscribers that ask for the same have their answers together.
    ///
    /// If there are too many topics, see [`SharedOptions::max_topics`], the stream has only an
    /// error. A field with `#[graphql(shared)]` fails with it before the subscription starts.
    pub fn subscribe(&self, key: &K) -> SharedStream<T> {
        self.subscribe_scoped(key, ())
    }

    /// Subscribes to a key, and has answers together only with subscribers of the same scope.
    /// Resolvers find the scope as data.
    pub fn subscribe_scoped<S>(&self, key: &K, scope: S) -> SharedStream<T>
    where
        S: Clone + Eq + Hash + Send + Sync + 'static,
    {
        SharedStream::new(self.topics.0.subscribe(key, Arc::new(scope)))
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
