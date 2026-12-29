// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Ends what a server that stops would wait for without an end.

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use futures_util::{FutureExt, future::BoxFuture, task::AtomicWaker};

use crate::runtime::Timer;

/// What the client is told.
pub(super) const SHUTTING_DOWN: &str = "The server is shutting down";

/// Ends the WebSocket connections and the subscriptions over HTTP of a server that stops.
///
/// A web server that stops waits for its requests over HTTP, and a subscription can be one
/// without an end. It does not wait for a WebSocket, or that without an end as well. Give
/// this to the [`WebSocketOptions`](crate::http::WebSocketOptions::shutdown) and to the
/// [`RequestOptions`](crate::http::RequestOptions::shutdown), keep a copy, and call
/// [`close`](Self::close) before the server is stopped. A copy is for the same connections.
///
/// ```
/// use std::time::Duration;
///
/// use graphql_turbo::http::{RequestOptions, Shutdown, WebSocketOptions};
///
/// # async fn stop() {
/// let shutdown = Shutdown::default();
/// let for_websockets = WebSocketOptions::default().shutdown(&shutdown);
/// let for_requests = RequestOptions::default().shutdown(&shutdown);
/// // Once the server has to stop:
/// shutdown.close(Duration::from_secs(10)).await;
/// # }
/// ```
#[derive(Clone, Default)]
pub struct Shutdown(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// How long the operations may still run. It is there once the server stops.
    timeout: OnceLock<Duration>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    members: HashMap<u64, Arc<AtomicWaker>>,
    /// Those who wait until there is no member.
    waiting: HashMap<u64, Waker>,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Shutdown {
    /// Ends all of them, and lets no new one in. This starts at once, whether the future
    /// that it returns is awaited or not.
    ///
    /// - A request for a WebSocket is refused with the status 503. So is one whose client
    ///   takes the events of a subscription as the parts of a `multipart/mixed` body, unless it
    ///   is a `GET`, which has one response.
    /// - An operation that a client starts on a WebSocket is refused with an `error` message.
    ///   The code of both is
    ///   [`SERVER_SHUTTING_DOWN`](crate::ErrorCode::ServerShuttingDown).
    /// - The operations that run go on. A WebSocket is closed with the code 1001 as soon as it
    ///   has none, and after this time in any case, which ends those that are left. A
    ///   subscription often runs until then. Over HTTP its last part has the error
    ///   `SERVER_SHUTTING_DOWN`, and the body ends as it should.
    /// - With the feature `incremental-delivery`, what `@defer` and `@stream` left for later
    ///   has the same time. The last part then has this error for each that is missing. A new
    ///   query is answered in one response.
    /// - A request whose response comes whole is answered as before, and the server waits for
    ///   it itself.
    ///
    /// The future is ready when all of them have ended. That is after this time at the
    /// latest, as long as the runtime runs their tasks: a client that takes nothing does
    /// not hold it up. Dropping it changes nothing for the connections.
    ///
    /// Only the first call sets the time. The future of a later one waits in the same way.
    pub fn close(&self, timeout: Duration) -> ShutdownDone {
        let mut state = self.0.state();
        // While it is locked, so that no member comes in after this unnoticed.
        let _ = self.0.timeout.set(timeout);
        let wakers: Vec<_> = state.members.values().cloned().collect();
        let id = state.id();
        drop(state);
        for waker in wakers {
            waker.wake();
        }
        ShutdownDone {
            shared: self.0.clone(),
            id,
        }
    }

    pub(super) fn is_closing(&self) -> bool {
        self.0.timeout.get().is_some()
    }

    /// Adds something that the server has to wait for, unless it stops already.
    pub(super) fn accept(&self) -> Option<Member> {
        let state = self.0.state();
        (!self.is_closing()).then(|| self.add(state))
    }

    fn add(&self, mut state: MutexGuard<'_, State>) -> Member {
        let waker = Arc::new(AtomicWaker::new());
        let id = state.id();
        state.members.insert(id, waker.clone());
        Member {
            shared: self.0.clone(),
            id,
            waker,
        }
    }
}

impl fmt::Debug for Shutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shutdown")
            .field("timeout", &self.0.timeout.get())
            .field("members", &self.0.state().members.len())
            .finish()
    }
}

/// Is ready when there is nothing left to end. See [`Shutdown::close`].
#[must_use = "the server should run until its connections have ended"]
pub struct ShutdownDone {
    shared: Arc<Shared>,
    id: u64,
}

impl Future for ShutdownDone {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = self.shared.state();
        if state.members.is_empty() {
            return Poll::Ready(());
        }
        state.waiting.insert(self.id, cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for ShutdownDone {
    fn drop(&mut self) {
        self.shared.state().waiting.remove(&self.id);
    }
}

/// What a member has to do.
pub(super) enum Phase {
    Open,
    /// It ends when it has no operations.
    Closing,
    /// It ends now.
    Over,
}

/// One of those that the server waits for, until this is dropped.
pub(super) struct Member {
    shared: Arc<Shared>,
    id: u64,
    waker: Arc<AtomicWaker>,
}

impl Member {
    /// Tells its phase from now on.
    pub(super) fn watch(self, timer: Arc<dyn Timer>) -> Watch {
        Watch {
            member: self,
            timer,
            deadline: None,
        }
    }
}

/// Tells a [`Member`] what it has to do.
pub(super) struct Watch {
    member: Member,
    timer: Arc<dyn Timer>,
    deadline: Option<BoxFuture<'static, ()>>,
}

impl Watch {
    /// Is ready when the member has to end now.
    pub(super) fn poll_over(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self.poll(cx) {
            Phase::Open | Phase::Closing => Poll::Pending,
            Phase::Over => Poll::Ready(()),
        }
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Phase {
        let member = &self.member;
        if self.deadline.is_none() {
            // Before it is looked at, so that a call in between wakes the task.
            member.waker.register(cx.waker());
        }
        let Some(timeout) = member.shared.timeout.get() else {
            return Phase::Open;
        };
        let timer = &self.timer;
        let deadline = self.deadline.get_or_insert_with(|| timer.delay(*timeout));
        match deadline.poll_unpin(cx) {
            Poll::Ready(()) => Phase::Over,
            Poll::Pending => Phase::Closing,
        }
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.members.remove(&self.id);
        if !state.members.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut state.waiting);
        drop(state);
        for waker in waiting.into_values() {
            waker.wake();
        }
    }
}
