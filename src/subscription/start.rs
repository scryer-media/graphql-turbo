// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How a subscription begins, and the streams it then has.

#[cfg(feature = "shared-subscriptions")]
use std::any::Any;
use std::{
    future::Future,
    pin::Pin,
    task::{self, Poll},
};

use futures_util::{
    future::BoxFuture,
    ready,
    stream::{BoxStream, Stream, StreamExt},
};

use super::SubscriptionType;
use crate::{
    Context, ContextSelectionSet, Error, OutputType, Positioned, Response, ServerError,
    ServerResult, Value,
    base::{EventStream, ResolverError},
    parser::types::Field,
    resolver_utils::{
        Assured, AssuredThen, Call, Output, Returned, Sent, Told, guard_subscription,
        resolve_returned,
    },
    schema::no_object,
};
#[cfg(feature = "shared-subscriptions")]
use crate::{
    SchemaEnv,
    resolver_utils::View,
    shared_subscriptions::{Member, SharedStream},
};

/// The events of a field.
pub(crate) type Messages<'a, V> = Pin<Box<dyn Stream<Item = Message<V>> + Send + 'a>>;

pub(crate) struct Message<V> {
    /// Whether it is an error of the stream, which ends with it.
    pub(crate) is_last: bool,
    pub(crate) value: V,
}

/// What the events of a schema are. It is known where a subscription starts, so nothing
/// asks for it at an event.
pub(crate) trait EventKind: 'static {
    type Event<'a>: Send + Sync;

    /// Resolves an event with the selection set of its field.
    fn resolve<'a>(
        event: &'a Self::Event<'_>,
        ctx: &'a ContextSelectionSet<'_>,
        field: &'a Positioned<Field>,
        told: &'a Told<'_>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a;

    /// How to get to an event that several subscribers have together.
    #[cfg(feature = "shared-subscriptions")]
    type View: Copy + Send + Sync + 'static;

    /// Such an event of a field, for one of them or for all.
    #[cfg(feature = "shared-subscriptions")]
    fn shared<'a>(
        view: Self::View,
        schema_env: &'a SchemaEnv,
        field: &'a Field,
        event: &'a (dyn Any + Send + Sync),
    ) -> Self::Event<'a>;
}

/// The events of a schema of Rust types, which know how to resolve themselves.
pub(crate) enum Typed {}

impl EventKind for Typed {
    type Event<'a> = Returned<'a>;

    #[inline]
    fn resolve<'a>(
        event: &'a Self::Event<'_>,
        ctx: &'a ContextSelectionSet<'_>,
        field: &'a Positioned<Field>,
        told: &'a Told<'_>,
    ) -> impl Future<Output = ServerResult<Value>> + Send + 'a {
        resolve_returned(event, ctx, field, Some(told))
    }

    #[cfg(feature = "shared-subscriptions")]
    type View = for<'a> fn(&'a (dyn Any + Send + Sync)) -> Returned<'a>;

    #[cfg(feature = "shared-subscriptions")]
    fn shared<'a>(
        view: Self::View,
        _schema_env: &'a SchemaEnv,
        _field: &'a Field,
        event: &'a (dyn Any + Send + Sync),
    ) -> Returned<'a> {
        view(event)
    }
}

/// What became of subscribing to a field. The code the macros generate makes
/// these.
#[doc(hidden)]
#[must_use]
pub struct Subscribed<'a>(pub(super) Start<'a, Typed>);

pub(crate) enum Start<'a, K: EventKind> {
    /// There is no such field.
    Unknown,
    /// Something was wrong with an argument.
    Failed(Box<ServerError>),
    Later(BoxFuture<'a, Result<Started<'a, K>, NotStarted>>),
}

/// The events that a subscriber gets.
pub(crate) enum Started<'a, K: EventKind> {
    Own(Messages<'a, K::Event<'a>>),
    /// Others may have them too. Whether it has its answers together with them is up to what
    /// it asks for.
    #[cfg(feature = "shared-subscriptions")]
    Shared(Box<SharedSource<'a, K>>),
}

/// Makes a stream of a member, for it alone.
#[cfg(feature = "shared-subscriptions")]
pub(crate) type OwnMessages<'a, K> =
    Box<dyn FnOnce(Member) -> Messages<'a, <K as EventKind>::Event<'a>> + Send + 'a>;

/// A subscriber of a hub.
#[cfg(feature = "shared-subscriptions")]
pub(crate) struct SharedSource<'a, K: EventKind> {
    pub(crate) member: Member,
    pub(crate) view: K::View,
    /// The same as a stream of its own.
    pub(crate) own: OwnMessages<'a, K>,
}

/// Why there is no stream.
#[doc(hidden)]
pub enum NotStarted {
    /// The guard or the resolver says so. It is about the field.
    Refused(Error),
    /// The same for an error that has its place: an argument could not be read, or the
    /// guard of the type refuses.
    Argument(Box<ServerError>),
}

impl NotStarted {
    /// An argument could not be read.
    pub fn fail<S>(err: ServerError) -> Result<S, Self> {
        Self::stop(Box::new(err))
    }

    /// The same for an error that is boxed already.
    pub const fn stop<S>(err: Box<ServerError>) -> Result<S, Self> {
        Err(Self::Argument(err))
    }
}

impl From<Error> for NotStarted {
    fn from(err: Error) -> Self {
        Self::Refused(err)
    }
}

impl<'a> Subscribed<'a> {
    /// There is no such field.
    pub const fn none() -> Self {
        Self(Start::Unknown)
    }

    /// An argument could not be read.
    pub fn fail(err: ServerError) -> Self {
        Self::stop(Box::new(err))
    }

    /// The same for an error that is boxed already.
    pub const fn stop(err: Box<ServerError>) -> Self {
        Self(Start::Failed(err))
    }
}

fn messages<'a, S>(stream: S) -> Messages<'a, Returned<'a>>
where
    S: Stream + Send + 'a,
    S::Item: OutputType + 'a,
{
    Box::pin(stream.map(|item| Message {
        is_last: item.is_error(),
        value: item.into_returned(),
    }))
}

/// The resolver returns a stream.
#[doc(hidden)]
pub fn subscribe<'a, S, F>(both_are: (Sent<F>, Sent<S>), future: F) -> Subscribed<'a>
where
    S: EventStream + 'a,
    S::Item: OutputType + 'a,
    F: Future<Output = S> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |stream, stream_is| Ok(Started::Own(messages(Assured::new(stream, stream_is)))),
    )))))
}

/// The resolver returns a stream or an error.
#[doc(hidden)]
pub fn try_subscribe<'a, S, E, F>(both_are: (Sent<F>, Sent<S>), future: F) -> Subscribed<'a>
where
    S: EventStream + 'a,
    S::Item: OutputType + 'a,
    E: ResolverError,
    F: Future<Output = Result<S, E>> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |result: Result<S, E>, stream_is| match result {
            Ok(stream) => Ok(Started::Own(messages(Assured::new(stream, stream_is)))),
            Err(err) => Err(NotStarted::Refused(err.into())),
        },
    )))))
}

/// The field has a guard. Its arguments are read once that agrees, so the future does it.
#[doc(hidden)]
pub fn subscribe_guarded<'a, S, F>(both_are: (Sent<F>, Sent<S>), future: F) -> Subscribed<'a>
where
    S: EventStream + 'a,
    S::Item: OutputType + 'a,
    F: Future<Output = Result<S, NotStarted>> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |result: Result<S, NotStarted>, stream_is| {
            result.map(|stream| Started::Own(messages(Assured::new(stream, stream_is))))
        },
    )))))
}

/// The resolver returns events that several subscribers have together.
#[cfg(feature = "shared-subscriptions")]
#[doc(hidden)]
pub fn subscribe_shared<'a, T, F>(
    both_are: (Sent<F>, Sent<SharedStream<T>>),
    future: F,
) -> Subscribed<'a>
where
    T: OutputType + 'static,
    F: Future<Output = SharedStream<T>> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |stream: SharedStream<T>, _| {
            shared::<Typed>(stream.member, view_shared::<T>, Box::new(own_messages::<T>))
        },
    )))))
}

/// The same, or an error.
#[cfg(feature = "shared-subscriptions")]
#[doc(hidden)]
pub fn try_subscribe_shared<'a, T, E, F>(
    both_are: (Sent<F>, Sent<SharedStream<T>>),
    future: F,
) -> Subscribed<'a>
where
    T: OutputType + 'static,
    E: ResolverError,
    F: Future<Output = Result<SharedStream<T>, E>> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |result: Result<SharedStream<T>, E>, _| match result {
            Ok(stream) => {
                shared::<Typed>(stream.member, view_shared::<T>, Box::new(own_messages::<T>))
            }
            Err(err) => Err(NotStarted::Refused(err.into())),
        },
    )))))
}

/// The same for a field with a guard, see [`subscribe_guarded`].
#[cfg(feature = "shared-subscriptions")]
#[doc(hidden)]
pub fn subscribe_guarded_shared<'a, T, F>(
    both_are: (Sent<F>, Sent<SharedStream<T>>),
    future: F,
) -> Subscribed<'a>
where
    T: OutputType + 'static,
    F: Future<Output = Result<SharedStream<T>, NotStarted>> + 'a,
{
    Subscribed(Start::Later(Box::into_pin(Box::new(AssuredThen::new(
        future,
        both_are,
        |result: Result<SharedStream<T>, NotStarted>, _| {
            shared::<Typed>(
                result?.member,
                view_shared::<T>,
                Box::new(own_messages::<T>),
            )
        },
    )))))
}

/// The subscriber does not start if the hub has no place for it.
#[cfg(feature = "shared-subscriptions")]
pub(crate) fn shared<'a, K: EventKind>(
    mut member: Member,
    view: K::View,
    own: OwnMessages<'a, K>,
) -> Result<Started<'a, K>, NotStarted> {
    match member.take_failure() {
        Some(err) => Err(NotStarted::Refused(err)),
        None => Ok(Started::Shared(Box::new(SharedSource {
            member,
            view,
            own,
        }))),
    }
}

/// The events of a hub have the type of the hub, so there is always one.
#[cfg(feature = "shared-subscriptions")]
fn view_shared<T: OutputType + 'static>(event: &(dyn Any + Send + Sync)) -> Returned<'_> {
    let event = event.downcast_ref::<T>();
    Returned::view(event.map_or(View::null(), Output::view))
}

#[cfg(feature = "shared-subscriptions")]
fn own_messages<'a, T: OutputType + 'static>(member: Member) -> Messages<'a, Returned<'a>> {
    messages(SharedStream::<T>::new(member))
}

/// What a request for a stream comes to, once it has been read and checked.
pub(crate) enum Begun {
    /// It has one response.
    Answered(Response),
    Subscribed(BoxStream<'static, Response>),
}

/// The responses to a request for a stream. The request and the future that reads it
/// are gone once there is a subscription, which may be there for days.
pub(crate) enum Responses {
    Beginning(BoxFuture<'static, Begun>),
    Subscribed(BoxStream<'static, Response>),
    Ended,
}

impl Stream for Responses {
    type Item = Response;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Option<Response>> {
        loop {
            match &mut *self {
                Self::Beginning(begin) => match ready!(begin.as_mut().poll(cx)) {
                    Begun::Answered(response) => {
                        *self = Self::Ended;
                        return Poll::Ready(Some(response));
                    }
                    Begun::Subscribed(responses) => *self = Self::Subscribed(responses),
                },
                Self::Subscribed(responses) => return responses.as_mut().poll_next(cx),
                Self::Ended => return Poll::Ready(None),
            }
        }
    }
}

/// The root of the subscriptions, without its type. Its name is in the registry.
pub(crate) trait RootSubscription<K: EventKind>: Send + Sync {
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Start<'a, K>;
}

impl<T: SubscriptionType> RootSubscription<Typed> for T {
    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Start<'a, Typed> {
        let Some(slot) = T::FIELDS.slot(ctx.item.node.name.node.as_str()) else {
            return Start::Unknown;
        };
        let inputs = guard_subscription(ctx);
        if !T::FIELDS.is_guarded(slot) && inputs.is_none() {
            return SubscriptionType::subscribe(self, slot, ctx).0;
        }
        let guard = match T::FIELDS.is_guarded(slot) {
            true => SubscriptionType::guard(self, slot, ctx),
            false => Call::none(),
        };
        let subscribe = move || SubscriptionType::subscribe(self, slot, ctx);
        after_guard(guard, inputs, Box::new(subscribe), ctx)
    }
}

/// Subscribes once the guard of the type agrees, and then those of the input fields. Before
/// that no argument is read, and the guard of the field is not asked.
fn after_guard<'a>(
    guard: Call<'a>,
    inputs: Option<BoxFuture<'a, ServerResult<()>>>,
    subscribe: Box<dyn FnOnce() -> Subscribed<'a> + Send + 'a>,
    ctx: &'a Context<'a>,
) -> Start<'a, Typed> {
    Start::Later(Box::pin(async move {
        if let Err(err) = guard.wait(ctx).await {
            return NotStarted::fail(err);
        }
        if let Some(inputs) = inputs
            && let Err(err) = inputs.await
        {
            return NotStarted::fail(err);
        }
        match subscribe().0 {
            Start::Later(future) => future.await,
            Start::Failed(err) => NotStarted::stop(err),
            Start::Unknown => NotStarted::fail(no_object()),
        }
    }))
}
