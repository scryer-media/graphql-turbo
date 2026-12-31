// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Several events of a subscription, resolved at the same time and answered in order.
//!
//! Only for a schema that says so. Without that each event is resolved before the next one is
//! taken, see [`run`](super::run).

use std::{
    collections::VecDeque,
    future::poll_fn,
    pin::pin,
    sync::{Mutex, MutexGuard, PoisonError},
    task::Poll,
};

use futures_util::stream::{FuturesOrdered, StreamExt};

use super::{
    run::MessageField,
    start::{EventKind, Message, Messages},
};
use crate::{
    Context, Response,
    budget::{Meter, connection::Asked},
    context::QueryEnv,
    resolver_utils::Told,
    response_stream::{ResponseStream, send},
    validation::Limits,
};

/// How many events may be resolved at the same time at most. For each of them the server may
/// hold a whole response.
pub(crate) const MOST_AT_ONCE: usize = 256;

/// The events that were taken and have not been answered, in the order of the stream.
struct Taken<'a> {
    /// What each begins with, without anything that an answer uses up.
    env: &'a QueryEnv,
    /// Each has its own errors and counters.
    answers: Mutex<VecDeque<QueryEnv>>,
}

impl Taken<'_> {
    fn answers(&self) -> MutexGuard<'_, VecDeque<QueryEnv>> {
        self.answers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self) -> QueryEnv {
        let mut env = self.env.clone();
        env.start_event();
        self.answers().push_back(env.clone());
        env
    }

    fn end_first(&self) {
        self.answers().pop_front();
    }
}

/// To a WebSocket connection all of them are one answer.
impl Asked for Taken<'_> {
    fn meter(&self) -> Meter<'_> {
        self.env.meter()
    }

    fn limits(&self) -> &Limits {
        &self.env.limits
    }

    /// Also if it waits for the stream.
    fn is_sent(&self) -> bool {
        self.answers().is_empty()
    }

    fn bytes(&self) -> usize {
        let answers = self.answers();
        let bytes = answers.iter().map(|env| env.meter().counters.bytes());
        bytes.fold(0, usize::saturating_add)
    }
}

/// Resolves up to `most` events at once, and sends what each came to in the order in which the
/// stream gave them.
///
/// Whoever asks for the responses drives all of it. While nobody does, no event is taken and
/// none goes on. When this is dropped, so are the stream and all events that were taken.
///
/// An error of the stream is the last that is taken, so it is the last response as well.
pub(super) async fn respond_ahead<'a, 'm: 'a, K: EventKind>(
    ctx: &'a Context<'a>,
    env: &'a QueryEnv,
    told: Told<'a>,
    messages: Messages<'m, K::Event<'m>>,
    most: usize,
) {
    let taken = &Taken {
        env,
        answers: Mutex::default(),
    };
    // Dropped last, see `Answering`.
    let mut answering = env.room().is_some().then(|| env.answering());
    let all = pin!(async {
        let mut messages = Some(messages);
        let mut resolved = FuturesOrdered::new();
        loop {
            let next = poll_fn(|cx| {
                while resolved.len() < most
                    && let Some(source) = &mut messages
                    && let Poll::Ready(message) = source.poll_next_unpin(cx)
                {
                    let Some(Message { is_last, value }) = message else {
                        messages = None;
                        break;
                    };
                    if is_last {
                        messages = None;
                    }
                    resolved.push_back(respond::<K>(ctx, taken.begin(), told, value));
                }
                match resolved.poll_next_unpin(cx) {
                    // It waits for the stream.
                    Poll::Ready(None) if messages.is_some() => Poll::Pending,
                    polled => polled,
                }
            });
            let Some(response) = next.await else {
                break;
            };
            taken.end_first();
            if let Some(response) = response {
                send(response).await;
            }
        }
    });
    match &mut answering {
        Some(answering) => answering.run(taken, all).await,
        None => all.await,
    }
}

/// The response to an event, in a stream of its own, as it is made for that. It has one.
async fn respond<K: EventKind>(
    ctx: &Context<'_>,
    env: QueryEnv,
    told: Told<'_>,
    event: K::Event<'_>,
) -> Option<Response> {
    let env = &env;
    let field = MessageField { ctx, env, told };
    let responses = pin!(ResponseStream::new(field.respond::<K>(event)));
    responses.into_future().await.0
}
