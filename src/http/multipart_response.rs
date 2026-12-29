// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a response in parts does when its client takes nothing, for all integrations.

use std::{
    pin::Pin,
    sync::{Arc, Mutex, PoisonError, TryLockError},
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    future::{AbortHandle, abortable},
    stream::BoxStream,
    task::{FutureObj, Spawn},
};

use super::{
    DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_WRITE_TIMEOUT, ResponseBody,
    interval::Interval,
    multipart_subscribe::{Frame, framed},
};
use crate::runtime::Timer;

/// How many bytes the server is given at once. It asks for more when it has sent some, so
/// this is also what a slow client has to take in the time of the
/// [`write_timeout`](MultipartResponseOptions::write_timeout).
const MAX_PIECE: usize = 16 * 1024;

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
pub(super) struct Runtime {
    pub(super) options: MultipartResponseOptions,
    pub(super) spawner: Box<dyn Spawn + Send>,
    pub(super) timer: Arc<dyn Timer>,
}

impl Runtime {
    /// The body with these parts.
    pub(super) fn body(
        self,
        parts: impl Stream<Item = Bytes> + Send + 'static,
        frame: &'static Frame,
    ) -> ResponseBody {
        let Self {
            options,
            spawner,
            timer,
        } = self;
        let interval = options.keepalive_interval;
        let heartbeat = interval.map(|interval| Interval::new(timer.clone(), interval));
        let pieces = framed(parts, frame, heartbeat);
        ResponseBody::Stream(match options.write_timeout {
            Some(timeout) => with_write_timeout(pieces, timeout, spawner, timer),
            None => pieces,
        })
    }
}

/// Ends the body if the server does not ask for its next piece in this time.
///
/// A server asks when it has place for more, and does not poll the body before. So the body
/// cannot notice this itself: a task looks after it, which ends with it.
fn with_write_timeout(
    pieces: BoxStream<'static, Bytes>,
    timeout: Duration,
    spawner: Box<dyn Spawn + Send>,
    timer: Arc<dyn Timer>,
) -> BoxStream<'static, Bytes> {
    Watched {
        shared: Arc::new(Mutex::new(Shared {
            pieces: Some(pieces),
            rest: Bytes::new(),
            is_sending: false,
            was_asked: false,
        })),
        watch: Watch::New {
            timeout,
            spawner,
            timer,
        },
    }
    .boxed()
}

struct Shared {
    /// Nothing once the body is over.
    pieces: Option<BoxStream<'static, Bytes>>,
    /// What is left of a long piece.
    rest: Bytes,
    /// Whether the server has a piece that it may not have sent yet.
    is_sending: bool,
    /// Whether the server asked for a piece since this was looked at.
    was_asked: bool,
}

impl Shared {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.was_asked = true;
        self.is_sending = false;
        let Some(pieces) = &mut self.pieces else {
            return Poll::Ready(None);
        };
        if self.rest.is_empty() {
            match pieces.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(piece)) => self.rest = piece,
                Poll::Ready(None) => {
                    self.pieces = None;
                    return Poll::Ready(None);
                }
            }
        }
        self.is_sending = true;
        let length = self.rest.len().min(MAX_PIECE);
        Poll::Ready(Some(self.rest.split_to(length)))
    }
}

struct Watched {
    shared: Arc<Mutex<Shared>>,
    watch: Watch,
}

enum Watch {
    /// Until the first piece is sent.
    New {
        timeout: Duration,
        spawner: Box<dyn Spawn + Send>,
        timer: Arc<dyn Timer>,
    },
    Running(AbortHandle),
}

impl Stream for Watched {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        let shared = &self.shared;
        let piece = shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .poll_next(cx);
        if let (
            Poll::Ready(Some(_)),
            Watch::New {
                timeout,
                spawner,
                timer,
            },
        ) = (&piece, &self.watch)
        {
            let (watch, handle) = abortable(watch(shared.clone(), *timeout, timer.clone()));
            let task = async move {
                // It is aborted when the body is dropped.
                let _ = watch.await;
            };
            // A runtime that starts no more tasks is ending, and the body with it.
            let _ = spawner.spawn_obj(FutureObj::new(Box::new(task)));
            self.watch = Watch::Running(handle);
        }
        piece
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        if let Watch::Running(handle) = &self.watch {
            handle.abort();
        }
        // The task can have the rest for a while longer.
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let pieces = shared.pieces.take();
        drop(shared);
        drop(pieces);
    }
}

async fn watch(shared: Arc<Mutex<Shared>>, timeout: Duration, timer: Arc<dyn Timer>) {
    loop {
        timer.delay(timeout).await;
        let pieces = {
            let mut shared = match shared.try_lock() {
                Ok(shared) => shared,
                Err(TryLockError::Poisoned(shared)) => shared.into_inner(),
                // The server asks for a piece now.
                Err(TryLockError::WouldBlock) => continue,
            };
            if shared.is_sending && !shared.was_asked {
                shared.rest = Bytes::new();
                shared.pieces.take()
            } else {
                shared.was_asked = false;
                if shared.pieces.is_some() {
                    continue;
                }
                None
            }
        };
        // Not while it is locked: this drops what the operation has.
        drop(pieces);
        return;
    }
}
