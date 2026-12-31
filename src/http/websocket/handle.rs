// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Ends a connection that is open for as long as something else allows it.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use futures_util::{FutureExt, future::BoxFuture};

use crate::runtime::Timer;

/// Ends WebSocket connections from outside: at once, or when a time is over, such as that of
/// the token that a client came with.
///
/// Put one into the [`Data`](crate::Data) that
/// [`on_connection_init`](crate::http::WebSocketOptions::on_connection_init) returns, or into
/// what a connection has from its HTTP request. Of the two, the first counts. A copy is for
/// the same connections, so keep one to end them later or to give them more time. Resolvers
/// find it with `Context::data`.
///
/// A connection that ends drops all of its operations, and nothing more of them is sent. It is
/// closed with the code 4403, [`WsCloseCode::Forbidden`](crate::http::WsCloseCode::Forbidden).
/// If the client does not take what it is sent, nothing waits for it: it gets no code then.
///
/// Neither method waits, and to call one again is no error. A handle that is dropped ends
/// nothing, and the time that it set still holds. A connection that ends for another reason
/// leaves nothing behind in the handle.
///
/// ```
/// use std::time::Duration;
///
/// use graphql_turbo::{
///     Data, Result, Value,
///     http::{WebSocketHandle, WebSocketOptions},
/// };
///
/// async fn login(payload: Value) -> Result<Data> {
/// #   let time_left = |_: &Value| Duration::from_secs(60);
///     let handle = WebSocketHandle::default();
///     // How long the token in the payload is still good.
///     handle.close_after(time_left(&payload));
///     let mut data = Data::default();
///     data.insert(handle);
///     Ok(data)
/// }
///
/// let options = WebSocketOptions::default().on_connection_init(login);
/// ```
#[derive(Clone, Default)]
pub struct WebSocketHandle(Arc<Shared>);

#[derive(Default)]
struct Shared(Mutex<State>);

#[derive(Default)]
struct State {
    end: End,
    /// Another one each time that the time is set.
    version: u64,
    next_id: u64,
    /// The tasks of the connections that are open.
    waiting: HashMap<u64, Waker>,
}

#[derive(Clone, Copy, Debug, Default)]
enum End {
    #[default]
    Never,
    After(Duration),
    Now,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl WebSocketHandle {
    /// Ends the connections at once. One that comes with this later is accepted, and ends
    /// before it takes an operation.
    pub fn close(&self) {
        self.set(End::Now);
    }

    /// Ends the connections after this time, and with `None` not at all. It takes the place of
    /// the time that was set before, so it can be shorter or longer than that. After
    /// [`close`](Self::close) it does nothing.
    ///
    /// The time goes by on the timer of the server. It starts now for a connection that is
    /// open, and for another one when that is accepted.
    pub fn close_after(&self, time: impl Into<Option<Duration>>) {
        self.set(time.into().map_or(End::Never, End::After));
    }

    fn set(&self, end: End) {
        let mut state = self.0.state();
        if let End::Now = state.end {
            return;
        }
        state.end = end;
        state.version = state.version.wrapping_add(1);
        let waiting = std::mem::take(&mut state.waiting);
        // A task may be run by the one that wakes it.
        drop(state);
        for waker in waiting.into_values() {
            waker.wake();
        }
    }

    /// Tells a connection when it has to end.
    pub(super) fn watch(&self, timer: Arc<dyn Timer>) -> Ending {
        let mut state = self.0.state();
        state.next_id = state.next_id.wrapping_add(1);
        Ending {
            id: state.next_id,
            shared: self.0.clone(),
            timer,
            seen: None,
            delay: None,
        }
    }
}

impl fmt::Debug for WebSocketHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocketHandle")
            .field("end", &self.0.state().end)
            .finish_non_exhaustive()
    }
}

/// Why a connection ends by its [`WebSocketHandle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ended {
    TimeOver,
    Closed,
}

impl Ended {
    /// What the client is told.
    pub(super) const fn reason(self) -> &'static str {
        match self {
            Self::TimeOver => "The connection has expired",
            Self::Closed => "The server has closed the connection",
        }
    }
}

/// What a connection has of its [`WebSocketHandle`].
pub(super) struct Ending {
    shared: Arc<Shared>,
    id: u64,
    timer: Arc<dyn Timer>,
    /// The version that `delay` is of.
    seen: Option<u64>,
    delay: Option<BoxFuture<'static, ()>>,
}

impl Ending {
    /// Is ready when the connection has to end now.
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Ended> {
        let mut state = self.shared.state();
        let end = state.end;
        if let End::Now = end {
            return Poll::Ready(Ended::Closed);
        }
        let version = state.version;
        // While it is locked, so that no call in between goes unnoticed.
        let before = match state.waiting.get(&self.id) {
            Some(waker) if waker.will_wake(cx.waker()) => None,
            _ => state.waiting.insert(self.id, cx.waker().clone()),
        };
        drop(state);
        // The last waker of a task drops that, which is not to happen while it is locked.
        drop(before);
        if self.seen != Some(version) {
            self.seen = Some(version);
            self.delay = match end {
                End::After(time) => Some(self.timer.delay(time)),
                End::Never | End::Now => None,
            };
        }
        match &mut self.delay {
            Some(delay) => delay.poll_unpin(cx).map(|()| Ended::TimeOver),
            None => Poll::Pending,
        }
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        let waker = self.shared.state().waiting.remove(&self.id);
        // As above.
        drop(waker);
    }
}
