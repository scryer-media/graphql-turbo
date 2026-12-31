// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an application has of the shared subscriptions.

use std::{
    any::{Any, TypeId},
    error::Error,
    fmt::{self, Debug, Display, Formatter},
    hash::Hash,
    marker::PhantomData,
    sync::Arc,
};

use super::{
    SharedStream,
    topic::{DataFactory, ScopeValue, Settings, Topic, Topics},
};
use crate::{Data, ServerError, hash::HashMap};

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
#[derive(Clone)]
#[must_use]
pub struct SharedOptions {
    capacity: usize,
    lag: Lag,
    max_groups: usize,
    max_topics: usize,
    factories: HashMap<TypeId, DataFactory>,
}

impl SharedOptions {
    /// Keeps up to `capacity` events of a topic that some subscriber has yet to take, and does
    /// as `lag` says with a subscriber that needs older ones. A capacity of 0 is 1. No memory
    /// is reserved.
    ///
    /// The answers are kept with their events. So for the slowest subscriber there can be as
    /// many answers as `capacity`, for each group that has someone as slow.
    pub fn new(capacity: usize, lag: Lag) -> Self {
        Self {
            capacity: capacity.max(1),
            lag,
            max_groups: 64,
            max_topics: 10_000,
            factories: HashMap::default(),
        }
    }

    /// How many groups a topic may have. Subscribers beyond them resolve each event
    /// themselves. The default is 64.
    ///
    /// Clients make groups, with documents and variables that differ. This is how much work
    /// and memory they can make the topic share out.
    pub const fn max_groups(mut self, groups: usize) -> Self {
        self.max_groups = groups;
        self
    }

    /// How many topics with subscribers a [`SharedTopics`] may have. A subscription to
    /// another one fails with the code
    /// [`TooManySubscriptionTopics`](crate::ErrorCode::TooManySubscriptionTopics). The default
    /// is 10,000.
    ///
    /// A client can often subscribe to a topic that nobody sends anything to, and it counts as
    /// well. It is gone with its last subscriber.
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
    /// A group resolves with this data, and a subscriber that resolves an event itself with
    /// its own. So resolvers below a shared field should find the same types in both.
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

    fn settings(self) -> (Settings, usize) {
        let settings = Settings {
            capacity: self.capacity,
            lag: self.lag,
            max_groups: self.max_groups,
            factories: Arc::new(self.factories),
        };
        (settings, self.max_topics)
    }
}

impl Debug for SharedOptions {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedOptions")
            .field("capacity", &self.capacity)
            .field("lag", &self.lag)
            .field("max_groups", &self.max_groups)
            .field("max_topics", &self.max_topics)
            .finish_non_exhaustive()
    }
}

/// Events of one topic for any number of subscribers.
///
/// Its clones are the same hub. When the last one is dropped, the streams of the subscribers
/// end once they have what was sent. See the [module](super) for what is shared.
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
    /// A hub that keeps up to `capacity` events for subscribers that have yet to take them.
    /// See [`SharedOptions::new`].
    #[must_use]
    pub fn new(capacity: usize, lag: Lag) -> Self {
        Self::with_options(SharedOptions::new(capacity, lag))
    }

    /// The same with more options.
    #[must_use]
    pub fn with_options(options: SharedOptions) -> Self {
        let (settings, _) = options.settings();
        Self {
            hub: Arc::new(Hub(Arc::new(Topic::new(settings, None)))),
            events: PhantomData,
        }
    }

    /// Sends an event to all who have subscribed so far. It waits for none of them, and
    /// without subscribers it only drops the event.
    pub fn send(&self, event: T) {
        send(&self.hub.0, event);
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

fn send<T: Send + Sync + 'static>(topic: &Topic, event: T) {
    if !topic.is_empty() {
        topic.send(Arc::new(event));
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
/// topics. When the last one is dropped, the streams of the subscribers end once they have
/// what was sent. See the [module](super) for what is shared.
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
    /// Topics that each keep to these options.
    #[must_use]
    pub fn new(options: SharedOptions) -> Self {
        let (settings, max_topics) = options.settings();
        Self {
            topics: Arc::new(Handle(Arc::new(Topics::new(settings, max_topics)))),
            events: PhantomData,
        }
    }

    /// Sends an event to all who have subscribed to the key so far. It waits for none of them,
    /// and without subscribers it only drops the event.
    pub fn send(&self, key: &K, event: T) {
        if let Some(topic) = self.topics.0.get(key) {
            send(&topic, event);
        }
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
    FieldNotShared {
        /// Such as `Subscription.field`.
        field: String,
    },
    /// The document is not one that others may have too: an extension replaced it.
    DocumentNotKept,
    /// The request came with files.
    HasUploads,
    /// This field of the selection has a guard or takes an input with one, or it or its type
    /// is marked with `shared = false`.
    PerSubscriber {
        /// Such as `Type.field`.
        field: String,
    },
    /// A field has a directive that may change what it is.
    HasDirective {
        /// The name of the directive.
        directive: String,
    },
    /// The schema has no such field, which only a schema without the checks of the
    /// specification gets to.
    UnknownField {
        /// Such as `Type.field`.
        field: String,
    },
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
            Self::DocumentNotKept => f.write_str("the document is not kept for others"),
            Self::HasUploads => f.write_str("the request has files"),
            Self::PerSubscriber { field } => {
                write!(f, "the field `{field}` is not the same for all subscribers")
            }
            Self::HasDirective { directive } => {
                write!(f, "a field has the directive `@{directive}`")
            }
            Self::UnknownField { field } => write!(f, "there is no field `{field}`"),
        }
    }
}

impl Error for NotShared {}
