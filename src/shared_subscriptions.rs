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
//! There is no task for it. The first member of a group that gets to an event starts to
//! resolve it, and goes on with it each time that it can. The others are woken when the answer
//! is there. If a member is dropped meanwhile, another one goes on from where it was, and once
//! all of them are gone the work is dropped. A second member is woken each time that the work
//! can go on, so that a client that takes nothing does not hold up the others. A resolver with
//! side effects runs once for a group, and not for each subscriber.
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
//! The resolver of the subscription field itself, its arguments and the guards of both belong
//! to one subscriber as with any other subscription, and see its data.
//!
//! # The end of a hub
//!
//! A hub in the subscription root is there as long as the schema, and each running
//! subscription keeps that. So an application that stops, or that has no more events, says so
//! with [`SharedEvents::close`] or [`SharedTopics::close`]: then the streams end, and
//! `send` returns [`HubClosed`]. To drop its own handle does not do this.
//!
//! # When an event is not shared
//!
//! A subscriber resolves each event itself, with its own data beside that of its scope, if
//!
//! - its selection has a field or a type marked with `shared = false`, a field with a guard,
//!   one that can take an input with a guard, or a field with a directive other than `@skip`
//!   and `@include`;
//! - its topic has as many groups as [`SharedOptions::max_groups`] allows;
//! - its document is not one that others may have too, or it came with files.
//!
//! This is found once, when it subscribes. `Schema::check_shared_subscription` says it for a
//! document, which is for the tests of an application.
//!
//! # Extensions
//!
//! [`Extension::execute`](crate::extensions::Extension::execute) is called for each subscriber
//! and each event, around the answer that is shared. The data that it passes on is not there
//! for the resolvers. [`Extension::resolve`](crate::extensions::Extension::resolve) is not
//! called at all for an event that is shared. An extension that decides there who may see a
//! field does not do so for these: do not share such fields.
//!
//! # Limits
//!
//! What an answer uses up is measured once, and counts for each member as if it had resolved
//! the event itself.

use std::marker::PhantomData;

#[cfg(feature = "resolvers")]
mod hub;
#[cfg(feature = "resolvers")]
mod resolution;
#[cfg(feature = "resolvers")]
mod topic;

#[cfg(feature = "resolvers")]
pub use hub::{
    Delivery, HubClosed, Lag, NotShared, PerSubscriberCause, SharedEvents, SharedOptions,
    SharedTopics,
};
#[cfg(feature = "resolvers")]
pub(crate) use resolution::Work;
#[cfg(feature = "resolvers")]
pub(crate) use topic::{AnyEvent, DataFactory, GroupKey, Member, Next, Resolve, ScopeValue, Taken};

/// The events that a subscriber gets, which a resolver of a subscription returns.
///
/// With `#[graphql(shared)]` on the field, an event is resolved once for all subscribers that
/// ask for the same. Without it this is a stream as any other.
///
/// The error is that of a subscriber which gets no more events, see `Lag::End`. It is the last
/// item. The stream ends when the hub is closed, once the subscriber has all that was sent.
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
        self.member.poll_next(cx).map(|next| match next? {
            // It always has this type, see `SharedEvents`.
            Next::Event(taken) => taken.event.downcast().ok().map(Ok),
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
