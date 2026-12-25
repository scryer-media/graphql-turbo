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

/// Polls what a schema does with a request. A scalar may run another schema while
/// it is parsed, which then has its own rules and not those of the scalar.
///
/// A schema with other rules than the default ones makes them those of the thread
/// for each value. One with the default rules does not, so they are made to be
/// those here, which is one look at them for all of the values.
fn with_own_rules<T>(poll: impl FnOnce() -> T) -> T {
    #[cfg(feature = "dataloader")]
    let poll = || crate::after_poll::poll(poll);
    if InputRules::current() == InputRules::DEFAULT {
        poll()
    } else {
        InputRules::DEFAULT.apply(poll)
    }
}

pin_project_lite::pin_project! {
    /// A future of a schema, see [`with_own_rules`]. As large as that future: a
    /// pointer to it would stay in the future of the request.
    pub(crate) struct OwnRules<F> {
        #[pin]
        pub(crate) future: F,
    }
}

impl<F: Future> Future for OwnRules<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        with_own_rules(|| self.project().future.poll(cx))
    }
}

/// The same for the responses of a schema.
pub(crate) struct OwnRulesStream(pub(crate) BoxStream<'static, Response>);

impl Stream for OwnRulesStream {
    type Item = Response;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Response>> {
        with_own_rules(|| self.0.poll_next_unpin(cx))
    }
}
