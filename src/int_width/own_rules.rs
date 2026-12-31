// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Keeps the rules of a schema to its own requests.

use std::{
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{Stream, StreamExt, stream::BoxStream};

use super::*;
use crate::Response;
#[cfg(feature = "dataloader")]
use crate::after_poll;

/// Polls what a schema does with a request. A scalar may run another schema while
/// it is parsed, which then has its own rules and not those of the scalar.
///
/// A schema with other rules than the default ones makes them those of the thread
/// for each value. One with the default rules does not, so they are made to be
/// those here, which is one look at them for all of the values.
fn with_own_rules<T>(poll: impl FnOnce() -> T) -> T {
    if InputRules::current() == InputRules::DEFAULT {
        poll()
    } else {
        InputRules::DEFAULT.apply(poll)
    }
}

/// Polls a future or a stream of a schema, see [`with_own_rules`] and [`after_poll`].
fn poll_own<T>(
    waits: &mut Waits,
    cx: &mut Context<'_>,
    poll: impl FnOnce(&mut Context<'_>) -> T,
) -> T {
    #[cfg(feature = "dataloader")]
    {
        with_own_rules(|| after_poll::poll(waits, cx, poll))
    }
    #[cfg(not(feature = "dataloader"))]
    {
        let () = waits;
        with_own_rules(|| poll(cx))
    }
}

/// What the futures of a request wait for.
#[cfg(feature = "dataloader")]
type Waits = Option<std::sync::Arc<after_poll::Request>>;
#[cfg(not(feature = "dataloader"))]
type Waits = ();

pin_project_lite::pin_project! {
    /// A future of a schema, see [`with_own_rules`]. Little more than that future: a
    /// pointer to it would stay in the future of the request.
    pub(crate) struct OwnRules<F> {
        #[pin]
        future: F,
        waits: Waits,
    }
}

impl<F> OwnRules<F> {
    pub(crate) fn new(future: F) -> Self {
        Self {
            future,
            waits: Waits::default(),
        }
    }

    /// One that goes on by itself, whoever polls it. What it waits for wakes it, and not the
    /// request that polled it last.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn alone(future: F) -> Self {
        Self {
            future,
            #[cfg(feature = "dataloader")]
            waits: Some(after_poll::Request::new()),
            #[cfg(not(feature = "dataloader"))]
            waits: (),
        }
    }
}

impl<F: Future> Future for OwnRules<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        poll_own(this.waits, cx, |cx| this.future.poll(cx))
    }
}

/// The same for the responses of a schema, and what is done last with each of them.
pub(crate) struct OwnRulesStream<C> {
    stream: BoxStream<'static, Response>,
    complete: C,
    waits: Waits,
}

impl<C> OwnRulesStream<C> {
    pub(crate) fn new(stream: BoxStream<'static, Response>, complete: C) -> Self {
        Self {
            stream,
            complete,
            waits: Waits::default(),
        }
    }
}

impl<C: Fn(&mut Response) + Unpin> Stream for OwnRulesStream<C> {
    type Item = Response;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Response>> {
        let this = self.get_mut();
        let mut polled = poll_own(&mut this.waits, cx, |cx| this.stream.poll_next_unpin(cx));
        if let Poll::Ready(Some(response)) = &mut polled {
            (this.complete)(response);
        }
        polled
    }
}
