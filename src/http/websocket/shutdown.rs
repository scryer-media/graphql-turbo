// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Ends the connections of a server that stops.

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

/// Closes the WebSocket connections of a server that stops.
///
/// A web server that stops waits for its requests over HTTP. It does not wait for a
/// WebSocket, or it waits for one without an end. Give this to the
/// [`WebSocketOptions`](crate::http::WebSocketOptions::shutdown), keep a copy, and call
/// [`close`](Self::close) before the server is stopped. A copy is for the same connections.
///
/// ```
/// use std::time::Duration;
///
/// use graphql_turbo::http::{WebSocketOptions, WebSocketShutdown};
///
/// # async fn stop() {
/// let shutdown = WebSocketShutdown::default();
/// let options = WebSocketOptions::default().shutdown(&shutdown);
/// // Once the server has to stop:
/// shutdown.close(Duration::from_secs(10)).await;
/// # }
/// ```
#[derive(Clone, Default)]
pub struct WebSocketShutdown(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// How long the operations may still run. It is there once the server stops.
    timeout: OnceLock<Duration>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    connections: HashMap<u64, Arc<AtomicWaker>>,
    /// Those who wait until there is no connection.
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

impl WebSocketShutdown {
    /// Closes all connections with the code 1001, and lets no new one in. This starts at
    /// once, whether the future that it returns is awaited or not.
    ///
    /// - A request for a connection is refused with the status 503.
    /// - An operation that a client starts is refused with an `error` message of the code
    ///   [`SERVER_SHUTTING_DOWN`](crate::ErrorCode::ServerShuttingDown).
    /// - The operations that run go on. A connection is closed as soon as it has none, and
    ///   after this time in any case, which ends those that are left. A subscription
    ///   often runs until then.
    ///
    /// The future is ready when all connections have ended. That is after this time at the
    /// latest, as long as the runtime runs their tasks: a client that takes nothing does
    /// not hold it up. Dropping it changes nothing for the connections.
    ///
    /// Only the first call sets the time. The future of a later one waits in the same way.
    pub fn close(&self, timeout: Duration) -> WebSocketsClosed {
        let _ = self.0.timeout.set(timeout);
        let mut state = self.0.state();
        let wakers: Vec<_> = state.connections.values().cloned().collect();
        let id = state.id();
        drop(state);
        for waker in wakers {
            waker.wake();
        }
        WebSocketsClosed {
            shared: self.0.clone(),
            id,
        }
    }

    pub(super) fn is_closing(&self) -> bool {
        self.0.timeout.get().is_some()
    }

    /// Adds a connection, which has to be polled with what this returns.
    pub(super) fn join(&self, timer: Arc<dyn Timer>) -> Member {
        let waker = Arc::new(AtomicWaker::new());
        let mut state = self.0.state();
        let id = state.id();
        state.connections.insert(id, waker.clone());
        drop(state);
        Member {
            shared: self.0.clone(),
            id,
            waker,
            timer,
            deadline: None,
        }
    }
}

impl fmt::Debug for WebSocketShutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocketShutdown")
            .field("timeout", &self.0.timeout.get())
            .field("connections", &self.0.state().connections.len())
            .finish()
    }
}

/// Is ready when all connections have ended. See [`WebSocketShutdown::close`].
#[must_use = "the server should run until the connections are closed"]
pub struct WebSocketsClosed {
    shared: Arc<Shared>,
    id: u64,
}

impl Future for WebSocketsClosed {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = self.shared.state();
        if state.connections.is_empty() {
            return Poll::Ready(());
        }
        state.waiting.insert(self.id, cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for WebSocketsClosed {
    fn drop(&mut self) {
        self.shared.state().waiting.remove(&self.id);
    }
}

/// What a connection has to do.
pub(super) enum Phase {
    Open,
    /// It ends when it has no operations.
    Closing,
    /// It ends now.
    Over,
}

/// One of the connections, until this is dropped.
pub(super) struct Member {
    shared: Arc<Shared>,
    id: u64,
    waker: Arc<AtomicWaker>,
    timer: Arc<dyn Timer>,
    deadline: Option<BoxFuture<'static, ()>>,
}

impl Member {
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Phase {
        if self.deadline.is_none() {
            // Before it is looked at, so that a call in between wakes the task.
            self.waker.register(cx.waker());
        }
        let Some(timeout) = self.shared.timeout.get() else {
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
        state.connections.remove(&self.id);
        if !state.connections.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut state.waiting);
        drop(state);
        for waker in waiting.into_values() {
            waker.wake();
        }
    }
}
