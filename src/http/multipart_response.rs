// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a response in parts does when its client takes nothing, for all integrations.

use std::{
    future::{pending, poll_fn},
    pin::{Pin, pin},
    sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    future::{AbortHandle, Either, abortable, select},
    stream::BoxStream,
    task::{FutureObj, Spawn},
};

use super::{
    DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, MAX_PIECE_SIZE, ResponseBody,
    interval::Interval,
    multipart_subscribe::Parts,
    shutdown::{Shutdown, Watch},
};
use crate::runtime::{Runtime, Timer};

/// The settings of the responses that a client takes in parts, as `multipart/mixed`. They
/// are the same for each integration, which has them from the
/// [`RequestOptions`](crate::http::RequestOptions::multipart_response).
///
/// ```
/// use std::time::Duration;
///
/// use graphql_turbo::http::{MultipartResponseOptions, RequestOptions};
///
/// let options = RequestOptions::default().multipart_response(
///     MultipartResponseOptions::default()
///         .keepalive_interval(Duration::from_secs(15))
///         .write_timeout(None),
/// );
/// ```
#[derive(Clone, Copy, Debug)]
pub struct MultipartResponseOptions {
    pub(super) keepalive_interval: Option<Duration>,
    pub(super) write_timeout: Option<Duration>,
}

impl Default for MultipartResponseOptions {
    fn default() -> Self {
        Self {
            keepalive_interval: Some(DEFAULT_KEEPALIVE_INTERVAL),
            write_timeout: Some(DEFAULT_WRITE_TIMEOUT),
        }
    }
}

impl MultipartResponseOptions {
    /// Sets after how long without a part the client gets one with `{}`, which it passes
    /// over. The default is [`DEFAULT_KEEPALIVE_INTERVAL`], and `None` never sends one.
    ///
    /// A server notices that a client is gone when it sends something, at the latest. So
    /// without this, a subscription that has no events can stay for a client that is gone.
    /// A proxy in front of the server closes a connection on which nothing was sent for some
    /// time, and that time has to be longer than this one.
    #[must_use]
    pub fn keepalive_interval(self, interval: impl Into<Option<Duration>>) -> Self {
        Self {
            keepalive_interval: interval.into(),
            ..self
        }
    }

    /// Sets how long a client can take nothing of what is sent to it. The default is
    /// [`DEFAULT_WRITE_TIMEOUT`], and `None` waits without an end.
    ///
    /// The operation ends then, and what it holds is dropped. The body ends without its last
    /// boundary, so a client that reads on sees that it is not whole. A client that takes
    /// some of a part stays, however long the whole of it takes. When such a one stops, it is
    /// noticed after at most twice this time.
    ///
    /// What the server and the system keep for the client counts as taken. So a client that
    /// reads nothing is noticed once there is no more place for what is sent.
    #[must_use]
    pub fn write_timeout(self, timeout: impl Into<Option<Duration>>) -> Self {
        Self {
            write_timeout: timeout.into(),
            ..self
        }
    }
}

/// What a body in parts needs beside its parts.
pub(super) struct InParts {
    pub(super) options: MultipartResponseOptions,
    pub(super) shutdown: Option<Shutdown>,
    pub(super) runtime: Runtime,
}

/// The server stops, and lets nothing in that it would have to wait for.
pub(super) struct Stopping;

impl InParts {
    /// Has a server that stops wait for the operation, and tells when to end it. Nothing if
    /// the server never says that it stops.
    pub(super) fn watch(&self) -> Result<Option<Watch>, Stopping> {
        let Some(shutdown) = &self.shutdown else {
            return Ok(None);
        };
        let member = shutdown.accept().ok_or(Stopping)?;
        Ok(Some(member.watch(self.runtime.timer.clone())))
    }

    pub(super) fn heartbeat(&self) -> Option<Interval> {
        let interval = self.options.keepalive_interval?;
        Some(Interval::new(self.runtime.timer.clone(), interval))
    }

    pub(super) fn body(self, parts: Parts<'static>, watch: Option<Watch>) -> ResponseBody {
        let Runtime { spawner, timer } = self.runtime;
        let timeout = self.options.write_timeout;
        ResponseBody::Stream(watched(parts, timeout, watch, &*spawner, timer))
    }
}

/// Looks after a body: ends it if the server does not ask for its next piece in this time,
/// and its operation if the server stops.
///
/// A server asks when it has place for more, and does not poll the body before. So the body
/// cannot notice this itself: a task looks after it, which ends with it.
fn watched(
    parts: Parts<'static>,
    timeout: Option<Duration>,
    stop: Option<Watch>,
    spawner: &dyn Spawn,
    timer: Arc<dyn Timer>,
) -> BoxStream<'static, Bytes> {
    if timeout.is_none() && stop.is_none() {
        return parts.boxed();
    }
    let shared = Arc::new(Mutex::new(Shared {
        parts: Some(parts),
        rest: Bytes::new(),
        is_sending: false,
        was_asked: false,
        can_stop: stop.is_some(),
        waker: None,
    }));
    let (watch, handle) = abortable(watch(shared.clone(), timeout, stop, timer));
    let task = async move {
        // It is aborted when the body is dropped.
        let _ = watch.await;
    };
    // A runtime that starts no more tasks is ending, and the body with it.
    let _ = spawner.spawn_obj(FutureObj::new(Box::new(task)));
    Watched { shared, handle }.boxed()
}

struct Shared {
    /// Nothing once the body is over.
    parts: Option<Parts<'static>>,
    /// What is left of a long piece.
    rest: Bytes,
    /// Whether the server has a piece that it may not have sent yet.
    is_sending: bool,
    /// Whether the server asked for a piece since this was looked at.
    was_asked: bool,
    /// Whether the operation can be ended while the server waits for a piece.
    can_stop: bool,
    /// The server that waits for one, if so.
    waker: Option<Waker>,
}

impl Shared {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.was_asked = true;
        self.is_sending = false;
        let Some(parts) = &mut self.parts else {
            return Poll::Ready(None);
        };
        if self.rest.is_empty() {
            match parts.poll_next(cx) {
                Poll::Pending => {
                    if self.can_stop {
                        self.waker = Some(cx.waker().clone());
                    }
                    return Poll::Pending;
                }
                Poll::Ready(Some(piece)) => self.rest = piece,
                Poll::Ready(None) => {
                    self.parts = None;
                    return Poll::Ready(None);
                }
            }
        }
        self.is_sending = true;
        let length = self.rest.len().min(MAX_PIECE_SIZE);
        Poll::Ready(Some(self.rest.split_to(length)))
    }
}

struct Watched {
    shared: Arc<Mutex<Shared>>,
    handle: AbortHandle,
}

impl Stream for Watched {
    type Item = Bytes;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        lock(&self.shared).poll_next(cx)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.handle.abort();
        // The task can have the rest for a while longer.
        let mut shared = lock(&self.shared);
        let parts = shared.parts.take();
        drop(shared);
        drop(parts);
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn watch(
    shared: Arc<Mutex<Shared>>,
    timeout: Option<Duration>,
    stop: Option<Watch>,
    timer: Arc<dyn Timer>,
) {
    let mut is_untaken = pin!(async {
        match timeout {
            Some(timeout) => end_untaken(&shared, timeout, &*timer).await,
            None => pending().await,
        }
    });
    if let Some(mut stop) = stop {
        let is_over = poll_fn(|cx| stop.poll_over(cx));
        if let Either::Left(_) = select(&mut is_untaken, is_over).await {
            return;
        }
        end(&shared);
    }
    // The client may take what is left.
    is_untaken.await;
}

/// Ends the operation. The body goes on to its end, for a client that takes it.
fn end(shared: &Mutex<Shared>) {
    let mut shared = lock(shared);
    let operation = shared.parts.as_mut().and_then(Parts::stop);
    let waker = shared.waker.take();
    drop(shared);
    // Not while it is locked: this drops what the operation has.
    drop(operation);
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// Is ready when the body is over, which it is once nothing was taken of it for this time.
async fn end_untaken(shared: &Mutex<Shared>, timeout: Duration, timer: &dyn Timer) {
    loop {
        timer.delay(timeout).await;
        let parts = {
            let mut shared = match shared.try_lock() {
                Ok(shared) => shared,
                Err(TryLockError::Poisoned(shared)) => shared.into_inner(),
                // The server asks for a piece now.
                Err(TryLockError::WouldBlock) => continue,
            };
            if shared.is_sending && !shared.was_asked {
                shared.rest = Bytes::new();
                shared.parts.take()
            } else {
                shared.was_asked = false;
                if shared.parts.is_some() {
                    continue;
                }
                None
            }
        };
        // Not while it is locked: this drops what the operation has.
        drop(parts);
        return;
    }
}
