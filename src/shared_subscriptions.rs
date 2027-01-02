// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Events for many subscribers, each resolved once for all that ask for the same.
//!
//! Without this, each subscriber has a stream of its own, and each of its events is resolved
//! and written to JSON for it alone. With 5,000 clients on one subscription, an event is
//! executed 5,000 times. Here the subscribers of a [`SharedEvents`], or of one key of a
//! [`SharedTopics`], are in groups: those that sent the same operation with the same
//! variables, in one scope. An event is resolved once for each group, and all of its members
//! send the same bytes.
//!
//! **An answer that is shared is seen by all members of the group.** Share a field only if
//! every client that may ask for it within one scope sees the same value. What depends on who
//! asks has a scope of its own, or is marked with `#[graphql(shared = false)]`.
//!
//! ```rust
//! # #[cfg(feature = "resolvers")] {
//! use graphql_turbo::{shared_subscriptions::*, *};
//!
//! #[derive(SimpleObject)]
//! struct JobProgress {
//!     percent: u8,
//! }
//!
//! #[derive(Clone, PartialEq, Eq, Hash)]
//! struct Tenant(u32);
//!
//! struct Subscription {
//!     topics: SharedTopics<u64, JobProgress>,
//! }
//!
//! #[Subscription]
//! impl Subscription {
//!     #[graphql(shared)]
//!     async fn job_progress(
//!         &self,
//!         ctx: &Context<'_>,
//!         id: u64,
//!     ) -> Result<SharedStream<JobProgress>> {
//!         let tenant = ctx.data::<Tenant>()?.clone();
//!         Ok(self.topics.subscribe_scoped(&id, tenant))
//!     }
//! }
//! # }
//! ```
//!
//! # Who resolves an event
//!
//! A task of its own, which the first member of a group that gets to the event starts with the
//! spawner of the hub. The members are woken once, when the answer is there. When the last one
//! that waits for it is gone, the task is woken and ends. Each member gets the events in the
//! order of the hub, one after the other, so a group has no more tasks at once than members,
//! and mostly one. An event is resolved again only for a slow member whose answer there was no
//! room to keep, see the limits below.
//!
//! The spawner is what a `DataLoader` takes too: with the feature `tokio` it is a
//! `TokioSpawner`, and for another runtime an implementation of
//! [`Spawn`](crate::runtime::Spawn). A hub takes a [`Timer`](crate::runtime::Timer) with it,
//! which only [`SharedOptions::min_interval`] waits for.
//!
//! A resolver with side effects runs once for a group, and not for each subscriber. If it
//! panics, it is not called again: each member gets an error with the code
//! [`SharedEventFailed`](crate::ErrorCode::SharedEventFailed) for this event, and its
//! subscription goes on with the next one. So does one that comes later and asks for the same,
//! for as long as the topic keeps the event. There are two limits to that:
//!
//! - A topic remembers up to 64 groups which have no members any more, each with its operation and
//!   variables, until these events are gone. With one more, it forgets the oldest, and who comes
//!   later and asks for the same as that one has the resolver called again.
//! - Without [`SharedOptions::replay`], an event that all members of the group have taken is not
//!   tied to its resolution any more. Who comes into the group while that still runs, and has yet
//!   to take the event, starts a second one. If the resolver panics, it may do so in both.
//!
//! If the spawner refuses the task, or if the runtime drops it, the members get the same error,
//! but who comes later has the event resolved once more.
//!
//! A subscriber that is in no group resolves its events in its own task, as with any other
//! subscription, and a panic is one of that task.
//!
//! # What a resolver sees
//!
//! [`Context::data`](crate::Context::data) has the data of the schema, the scope, and what
//! [`SharedOptions::data`] makes for each resolution. That is so for each event of a field with
//! `#[graphql(shared)]`, also if a subscriber resolves it itself.
//!
//! **A resolver that reads data of the request or the connection needs
//! `#[graphql(shared = false)]`.** While an event is resolved for a group there is no such data:
//! `Context::data` has the same error as for data that nobody put there, and
//! `Context::data_opt` has `None`. A subscriber that resolves an event itself has it, as guards
//! need it. So without the mark such a resolver answers differently in a group and outside of
//! one, and which of them it is depends on what others ask for.
//!
//! **What belongs to a task is not there either**: task-locals, thread-locals and the current
//! tracing span of a subscriber do not reach the resolvers of a group, as these run on a task of
//! the hub. In a subscriber that is in no group they run in its own task, and see what is there.
//! A span or a task-local for the shared work is put around it by the spawner:
//!
#![cfg_attr(all(feature = "resolvers", feature = "tracing"), doc = "```rust")]
#![cfg_attr(
    not(all(feature = "resolvers", feature = "tracing")),
    doc = "```rust,ignore"
)]
//! use graphql_turbo::runtime::{FutureObj, Spawn, SpawnError};
//! use tracing::Instrument;
//!
//! struct InSpan<S>(S);
//!
//! impl<S: Spawn> Spawn for InSpan<S> {
//!     fn spawn_obj(&self, future: FutureObj<'static, ()>) -> Result<(), SpawnError> {
//!         let future = future.instrument(tracing::info_span!(parent: None, "shared event"));
//!         self.0.spawn_obj(FutureObj::new(Box::pin(future)))
//!     }
//! }
//! ```
//!
//! The spawner itself is called in the task of a subscriber, so `parent: None` keeps the span
//! of that one out.
//!
//! All of this holds for a spawner that starts a task, as each runtime does. A `Spawn` that runs
//! the future inside of `spawn_obj` runs the resolvers in the task of whichever subscriber was
//! first, with its task-locals, and they end up in the answer of all others. **A hub must not be
//! given such a spawner**, nor one whose tasks take over the task-locals of whoever spawns them.
//!
//! The resolver of the subscription field itself, its arguments and the guards of both belong
//! to one subscriber as with any other subscription, and see its data.
//!
//! # The end of a hub
//!
//! A hub in the subscription root is there as long as the schema, and each running
//! subscription keeps that. So an application that stops, or that has no more events, says so
//! with [`SharedEvents::close`] or [`SharedTopics::close`]: then the streams end, and
//! `send` returns [`NotSent::Closed`]. To drop its own handle does not do this.
//!
//! # When an event is not shared
//!
//! A subscriber resolves each event itself, with its own data beside that of its scope, if
//!
//! - its selection has a field or a type marked with `shared = false`, a field with a guard,
//!   one that can take an input with a guard, or a field with a directive other than `@skip`
//!   and `@include`;
//! - its topic has as many groups in its scope as [`SharedOptions::max_groups`] allows, or as
//!   many scopes as [`SharedOptions::max_scopes`] does, or its WebSocket connection, or the
//!   client of [`SharedStream::for_client`], is in as many others as it may be;
//! - its document is not one that others may have too, or it came with files;
//! - the schema has an extension that does not say that events may be shared.
//!
//! This is found once, when it subscribes. Only for the number of groups it looks again before
//! each event, and joins its group once there is one or room for it. [`SharedStats`] says how
//! many subscribers are in no group.
//!
//! One event is not shared if the subscriber would be
//! the first of its group to ask for it, and its WebSocket connection already has an event that
//! is resolved for a group, see the limits below.
//!
//! `Schema::check_shared_subscription` says it for a
//! document, which is for the tests of an application.
//!
//! # Extensions
//!
//! A schema shares no events if it has an extension that does not say how it takes part. It says
//! so with [`ExtensionFactory::event_sharing`](crate::extensions::ExtensionFactory::event_sharing),
//! and [`EventSharing`](crate::extensions::EventSharing) has the answers. In short:
//! [`Extension::execute`](crate::extensions::Extension::execute) and
//! [`Extension::limits_used`](crate::extensions::Extension::limits_used) are called for each
//! subscriber and each event, around the answer that is shared, and
//! [`Extension::resolve`](crate::extensions::Extension::resolve) once for all of them or not at
//! all, as the extension says. The data that `execute` passes on is not there for the resolvers.
//!
//! Of the extensions of this crate, `Analyzer`, `LimitReport`, `Logger` and `Tracing` let events
//! be shared, and `Tracing` has the spans of the fields once. With `ApolloTracing` no event is
//! shared, as each response has the times of its own resolvers.
//!
//! # Only the newest events
//!
//! By default each subscriber gets all events. The options say what else it may be: only the
//! newest one, or that of each key, for a subscriber that is slow ([`SharedOptions::delivery`]);
//! no more than one in a time ([`SharedOptions::min_interval`]); the newest ones first for a new
//! subscriber ([`SharedOptions::replay`]); no answer twice in a row
//! ([`SharedOptions::distinct`]). They say which events a subscriber is sent, and never change
//! what is in an answer. They hold for each subscriber, in a group or not. An extension is called
//! for an answer that `distinct` does not send in the end, as it is part of what is compared.
//!
//! The order is
//!
//! - with [`Delivery::Every`] that in which the events are sent;
//! - with [`Delivery::Latest`] the same, with those left out for which there was a newer one;
//! - with [`Delivery::latest_by_key`] the same for each key. The keys wait in a line, in which
//!   none stays behind for more than `max_keys` answers. It says there what their order is.
//!
//! With an interval, an event is sent when it goes out. What is held goes out before a newer event
//! of any key does if its time has come.
//!
//! To send an event takes time for each group and to wake each subscriber that waits, and nothing
//! else for a subscriber, in all of these. With keys, there is the search for one among them, which
//! is logarithmic. A subscriber then goes over the keys that had events since it looked last. One
//! that keeps up has no memory for keys; one that does not has about 30 bytes for each key that
//! waits for it. With `distinct` it has a link to the last answer, or about 150 bytes for each
//! key, of up to `max_keys`.
//!
//! # Limits
//!
//! What an answer uses up is measured once, and counts for each member as if it had resolved
//! the event itself.
//!
//! A topic keeps an event until all subscribers have taken it, and at most as many as its
//! capacity. A subscriber for whom an event is no longer kept is behind, see [`Lag`]. The
//! answers that the topic keeps with the events have at most [`SharedOptions::max_bytes`] bytes
//! together, and those of all topics [`SharedOptions::max_total_bytes`]. If they are longer,
//! answers go and the events stay: what a slow subscriber still needs is resolved once more. It
//! is always the group with the most, and the topic with the most, that loses its oldest one. So
//! the long answers of one group, scope or topic cost another one nothing that has no more than
//! an equal part of the room.
//!
//! What a client can have resolved at once does not grow with the groups that it makes. The work
//! for a group has the limits of the schema for one request, and does not count with the other
//! operations of a WebSocket connection. So a connection starts one such work at a time: until
//! that is done, the other events that it would be the first to ask for are resolved by its own
//! operations, which share the limits of the connection. All in all, one connection has no more
//! resolvers that wait, objects that are held and bytes of responses that are not finished than
//! without a hub, and those of one more request.

use std::marker::PhantomData;

#[cfg(feature = "resolvers")]
mod answers;
#[cfg(feature = "resolvers")]
mod clients;
#[cfg(feature = "resolvers")]
mod delivery;
#[cfg(feature = "resolvers")]
mod drive;
#[cfg(feature = "resolvers")]
mod events;
#[cfg(feature = "resolvers")]
mod hub;
#[cfg(feature = "resolvers")]
mod pace;
#[cfg(feature = "resolvers")]
mod resolution;
#[cfg(feature = "resolvers")]
mod topic;

#[cfg(feature = "resolvers")]
#[cfg(feature = "resolvers")]
pub(crate) use delivery::{Answer, Distinct};
#[cfg(feature = "resolvers")]
pub use delivery::{ByKey, Delivery};
#[cfg(feature = "resolvers")]
pub use hub::{
    Lag, NotSent, NotShared, PerSubscriberCause, Sent, SharedEvents, SharedOptions, SharedStats,
    SharedTopics,
};
#[cfg(feature = "resolvers")]
pub(crate) use pace::{ConflationKey, Skipped};
#[cfg(feature = "resolvers")]
pub(crate) use resolution::{Wait, Work};
#[cfg(feature = "resolvers")]
pub(crate) use topic::{
    AnyEvent, DataFactory, GroupKey, Member, Next, Resolve, ScopeValue, Taken, What,
};

/// The events that a subscriber gets, which a resolver of a subscription returns.
///
/// With `#[graphql(shared)]` on the field, an event is resolved once for all subscribers that
/// ask for the same. Without it this is a stream as any other. But if the hub has
/// `SharedOptions::distinct` or `SharedOptions::report_skipped`, which are about answers, such a
/// stream has only an error, with the code `ErrorCode::SubscriptionNotShared`.
///
/// Any other error is that of a subscriber which gets no more events, see `Lag::End`. It is the
/// last item. The stream ends when the hub is closed, once the subscriber has all that was sent.
///
/// A build without the feature `resolvers` has only this of the module, for the signatures of
/// the resolvers.
#[must_use = "a stream does nothing unless it is polled"]
pub struct SharedStream<T> {
    #[cfg(feature = "resolvers")]
    pub(crate) member: topic::Member,
    events: PhantomData<fn() -> T>,
}

#[cfg(feature = "resolvers")]
impl<T> SharedStream<T> {
    pub(crate) const fn new(member: topic::Member) -> Self {
        Self {
            member,
            events: PhantomData,
        }
    }

    /// Says which client the subscription is for, such as the user who is signed in. It counts
    /// for that client in [`SharedOptions::max_topics`] and [`SharedOptions::max_groups`], and
    /// not for its WebSocket connection.
    ///
    /// **This is what makes the limits hold for a person**, over all of their connections. Without
    /// it each WebSocket connection has a share of its own, and 32 of them can take all topics, or
    /// eight all groups of one. So use it for WebSockets too if the application knows who
    /// subscribes, and bound the connections of a person in any case.
    ///
    /// The hub knows no other client than a WebSocket connection. **Subscriptions over plain
    /// HTTP, as with server-sent events or a multipart response, are each on their own to it.**
    /// So without this, one client can take all of the topics there. The key must be one that a
    /// client cannot choose: what the application found out when it signed in, or its address
    /// if that is known for sure, and not a header that it sends.
    ///
    /// A client that is in its share of the topics cannot subscribe to another one, whoever else
    /// is there. Then this stream has only an error, and a field with `#[graphql(shared)]` fails
    /// with it, with the code
    /// [`TooManySubscriptionTopics`](crate::ErrorCode::TooManySubscriptionTopics). This does not
    /// bound how many subscriptions a client has to one topic. To say the same client again
    /// changes nothing.
    ///
    /// The answers are the same, and are shared with other clients as before: for that there is
    /// `subscribe_scoped`. Keys of different types are different clients. They are compared and
    /// hashed while the hub is locked, so their `Eq` and `Hash` must not use the hub.
    ///
    /// ```ignore
    /// let user: &UserId = ctx.data()?;
    /// Ok(self.topics.subscribe(&id).for_client(user.clone()))
    /// ```
    pub fn for_client<C>(mut self, client: C) -> Self
    where
        C: Eq + std::hash::Hash + Send + Sync + 'static,
    {
        self.member.set_client(ConflationKey::new(client));
        self
    }
}

impl<T> std::fmt::Debug for SharedStream<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedStream").finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> futures_core::Stream for SharedStream<T> {
    type Item = crate::Result<std::sync::Arc<T>>;

    #[cfg(feature = "resolvers")]
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.member.poll_plain(cx).map(|next| match next? {
            Next::Event(taken) => match taken.what {
                // It always has this type, see `SharedEvents`.
                What::Event(event) => event.downcast().ok().map(Ok),
                // Only who asks for fields is in a group.
                What::Answer(_) => None,
            },
            Next::Failed(err) => Some(Err(err)),
        })
    }

    #[cfg(not(feature = "resolvers"))]
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(None)
    }
}
