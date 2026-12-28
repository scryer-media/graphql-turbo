// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How a subscription begins, and the streams it then has.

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
    resolver_utils::{Assured, AssuredThen, Output, Returned, Sent, Told, resolve_returned},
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

    /// How much of the text of a value was noted when it was made.
    fn noted(value: &Value) -> usize;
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

    #[inline]
    fn noted(_: &Value) -> usize {
        0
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
    Later(BoxFuture<'a, Result<Messages<'a, K::Event<'a>>, NotStarted>>),
}

/// Why there is no stream.
#[doc(hidden)]
pub enum NotStarted {
    /// The guard or the resolver says so. It is about the field.
    Refused(Error),
    /// An argument could not be read. It has its place.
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

    /// Whether there is no such field.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self.0, Start::Unknown)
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
        |stream, stream_is| Ok(messages(Assured::new(stream, stream_is))),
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
            Ok(stream) => Ok(messages(Assured::new(stream, stream_is))),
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
            result.map(|stream| messages(Assured::new(stream, stream_is)))
        },
    )))))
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
        SubscriptionType::subscribe(self, ctx).0
    }
}
