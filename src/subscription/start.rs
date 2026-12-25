// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How a subscription begins, and the streams it then has.

use std::{
    borrow::Cow,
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
    Context, Error, OutputType, Response, ServerError,
    base::{EventStream, ResolverError},
    resolver_utils::{Assured, AssuredThen, Output, Returned, Sent},
};

pub(super) type Messages<'a> = Pin<Box<dyn Stream<Item = Message<'a>> + Send + 'a>>;

pub(super) struct Message<'a> {
    /// Whether it is an error of the stream, which ends with it.
    pub(super) is_last: bool,
    pub(super) value: Returned<'a>,
}

/// What became of subscribing to a field. The code the macros generate makes
/// these.
#[doc(hidden)]
#[must_use]
pub struct Subscribed<'a>(pub(super) Start<'a>);

pub(super) enum Start<'a> {
    /// There is no such field.
    Unknown,
    /// Something was wrong with an argument.
    Failed(Box<ServerError>),
    Later(Pin<Box<dyn Future<Output = Result<Messages<'a>, Error>> + Send + 'a>>),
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

fn messages<'a, S>(stream: S) -> Messages<'a>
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
            Err(err) => Err(err.into()),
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

/// A subscription object, without its type. A schema holds its root as this.
pub(crate) trait RootSubscription: Send + Sync {
    fn type_name(&self) -> Cow<'static, str>;

    fn is_empty(&self) -> bool;

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a>;
}

impl<T: SubscriptionType> RootSubscription for T {
    fn type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn is_empty(&self) -> bool {
        T::is_empty()
    }

    fn subscribe<'a>(&'a self, ctx: &'a Context<'a>) -> Subscribed<'a> {
        SubscriptionType::subscribe(self, ctx)
    }
}
