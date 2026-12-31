// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a connection does with the messages of the client, whatever they come over.

use std::{
    any::TypeId,
    sync::Arc,
    task::{Context, Poll},
};

use futures_util::{FutureExt, future::BoxFuture};

use super::{
    Protocols, WebSocketHandle, WebSocketOptions, WsCloseCode, WsMessage,
    handle::{Ended, Ending},
    limits::ConnectionLimit,
    message::{ClientMessage, Received, ServerMessage},
};
use crate::{
    AnyExecutor, Data, ErrorCode, Executor, LimitMode, Result, ServerError, Value,
    budget::Peers,
    document_cache::size_of_request,
    http::{
        interval::Interval, json_values::MAX_JSON_VALUES, operations::Operations,
        shutdown::SHUTTING_DOWN,
    },
    runtime::Timer as RtTimer,
};

/// How long the id of an operation can be. Each message of it has the id again.
pub(super) const MAX_ID: usize = 1_024;

/// How many messages a connection takes before it asks its operations again. A client
/// that sends without a pause would keep them from running otherwise.
const MESSAGES_AT_ONCE: usize = 128;

/// What a connection has beside the messages of the client. It is compiled once,
/// in this crate.
pub(super) struct Connection {
    executor: AnyExecutor,
    pub(super) options: WebSocketOptions,
    phase: Phase,
    ping_fut: Option<BoxFuture<'static, Result<Option<Value>>>>,
    /// What the operations have beside what `on_connection_init` returns. Nothing is left of
    /// it once the connection is open.
    pub(super) connection_data: Data,
    operations: Operations,
    /// How many messages there were since the operations were asked. An answer to one of
    /// them ends a turn of the connection, but not this count.
    taken: usize,
    pub(super) max_json_values: usize,
    protocol: Protocols,
    /// Of the whole interval, or with the older protocol of half of it.
    keepalive_timer: Option<Interval>,
    /// How often the timer was ready since something came from the client.
    pub(super) silent: u8,
    /// Whether the next message is the first one that keeps the connection
    /// alive.
    keepalive_due: bool,
    /// There from `start` on.
    timer: Option<Arc<dyn RtTimer>>,
    /// There once the connection is open, if its data has a [`WebSocketHandle`].
    pub(super) ending: Option<Box<Ending>>,
    /// Whether the server stops. The connection is closed then once it has no operations.
    pub(super) is_closing: bool,
}

/// How far a connection is.
enum Phase {
    /// The message that initialises it is not there yet. It ends when the timer does, if
    /// there is one.
    Waiting(Option<BoxFuture<'static, ()>>),
    /// `on_connection_init` runs.
    Initialising(BoxFuture<'static, Result<Data>>),
    /// The client may start operations, which have this data.
    Open(Arc<Data>),
    /// Nothing comes after what was sent last.
    Closed,
}

/// What gives a connection the messages of the client.
pub(super) type Messages<'a> = &'a mut dyn FnMut(&mut Context<'_>) -> Poll<Option<Received>>;

/// How often the timer is ready in each interval.
const fn ticks(protocol: Protocols) -> u8 {
    match protocol {
        Protocols::GraphqlWs => 2,
        Protocols::GraphqlTransportWs => 1,
    }
}

impl Connection {
    pub(super) fn new(
        executor: AnyExecutor,
        protocol: Protocols,
        options: WebSocketOptions,
    ) -> Self {
        Self {
            executor,
            options,
            phase: Phase::Waiting(None),
            ping_fut: None,
            connection_data: Data::default(),
            operations: Operations::new(),
            taken: 0,
            max_json_values: MAX_JSON_VALUES,
            protocol,
            keepalive_timer: None,
            silent: 0,
            keepalive_due: false,
            timer: None,
            ending: None,
            is_closing: false,
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    /// The data of the operations, once there can be some.
    fn data(&self) -> Option<&Arc<Data>> {
        match &self.phase {
            Phase::Open(data) => Some(data),
            Phase::Waiting(_) | Phase::Initialising(_) | Phase::Closed => None,
        }
    }

    pub(super) fn poll(
        &mut self,
        messages: Messages<'_>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<WsMessage>> {
        if self.is_closed() {
            return Poll::Ready(None);
        }

        if self.keepalive_due {
            self.keepalive_due = false;
            return Poll::Ready(Some(ServerMessage::KeepAlive.into()));
        }

        // Whether all that came from the client was looked at.
        let mut is_read = false;
        loop {
            if let Phase::Initialising(init) = &mut self.phase
                && let Poll::Ready(res) = init.poll_unpin(cx)
            {
                return Poll::Ready(Some(self.initialised(res)));
            }

            if let Some(ping_fut) = &mut self.ping_fut
                && let Poll::Ready(res) = ping_fut.poll_unpin(cx)
            {
                self.ping_fut = None;
                return Poll::Ready(Some(match res {
                    Ok(payload) => ServerMessage::Pong(payload.as_ref()).into(),
                    Err(err) => self.refuse(WsCloseCode::ProtocolError, &err.message),
                }));
            }

            // What a client sends before the connection is accepted is an error
            // in the newer protocol, and waits for it in the older one.
            if self.ping_fut.is_some()
                || (matches!(self.phase, Phase::Initialising(_))
                    && self.protocol == Protocols::GraphqlWs)
            {
                break;
            }

            if self.taken == MESSAGES_AT_ONCE {
                cx.waker().wake_by_ref();
                break;
            }
            self.taken += 1;

            let received = match messages(cx) {
                Poll::Pending => {
                    is_read = true;
                    break;
                }
                Poll::Ready(None) => {
                    self.phase = Phase::Closed;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(received)) => received,
            };
            self.silent = 0;
            match received {
                Received::Message(message) => {
                    if let Some(answer) = self.receive(message) {
                        return Poll::Ready(Some(answer));
                    }
                    if self.is_closed() {
                        return Poll::Ready(None);
                    }
                }
                Received::Alive => {}
                Received::Close => {
                    return Poll::Ready(Some(self.close(WsCloseCode::Normal, "")));
                }
                Received::Ping(payload) => return Poll::Ready(Some(WsMessage::Pong(payload))),
                Received::TooManyValues => {
                    let reason = "The message has too many values";
                    return Poll::Ready(Some(self.close(WsCloseCode::TooLarge, reason)));
                }
                Received::TooLarge => {
                    let reason = "The message is too large";
                    return Poll::Ready(Some(self.close(WsCloseCode::TooLarge, reason)));
                }
                Received::Invalid(err) => {
                    let code = WsCloseCode::invalid(self.protocol);
                    return Poll::Ready(Some(self.close(code, &err.to_string())));
                }
            }
        }

        // After the messages, so that one which came in time counts.
        if let Phase::Waiting(Some(timer)) = &mut self.phase
            && timer.poll_unpin(cx).is_ready()
        {
            return Poll::Ready(Some(self.refuse(
                WsCloseCode::InitTimeout,
                "Connection initialisation timeout",
            )));
        }

        // After the messages, so that an answer which came in time counts.
        if let Some(keepalive_timer) = &mut self.keepalive_timer
            && keepalive_timer.poll(cx).is_ready()
        {
            return Poll::Ready(Some(self.keep_alive(is_read)));
        }

        self.taken = 0;
        if self.is_closing && self.operations.len() == 0 {
            return Poll::Ready(Some(self.go_away()));
        }
        self.operations.poll(cx).map(|(id, response)| {
            let message = match response {
                Some(response) if response.is_request_error() => {
                    let is_refused = self.operations.is_refused(&id);
                    self.operations.remove(&id);
                    // There was no room for its document.
                    if is_refused {
                        return Some(self.refuse_operation(&id, ConnectionLimit::OperationsSize));
                    }
                    ServerMessage::Error(self.protocol, &id, &response.errors).into()
                }
                Some(response) => ServerMessage::Next(self.protocol, &id, response).into(),
                None => ServerMessage::Complete(&id).into(),
            };
            Some(message)
        })
    }

    /// Takes a message of the client. The answer is `None` if there is none, or
    /// if there is one later.
    fn receive(&mut self, message: ClientMessage) -> Option<WsMessage> {
        match (self.protocol, message) {
            (_, ClientMessage::ConnectionInit { payload }) => {
                if !matches!(self.phase, Phase::Waiting(_)) {
                    return Some(self.refuse(
                        WsCloseCode::TooManyInits,
                        "Too many initialisation requests",
                    ));
                }
                match &self.options.settings().on_connection_init {
                    Some(callback) => {
                        self.phase = Phase::Initialising(callback(payload.unwrap_or_default()));
                    }
                    None => return Some(self.initialised(Ok(Data::default()))),
                }
            }
            (
                Protocols::GraphqlTransportWs,
                ClientMessage::Start { .. }
                | ClientMessage::Stop { .. }
                | ClientMessage::ConnectionTerminate,
            ) => {
                return Some(self.close(
                    WsCloseCode::InvalidMessage,
                    "This message is not one of graphql-transport-ws",
                ));
            }
            (
                protocol,
                ClientMessage::Start { id, mut payload }
                | ClientMessage::Subscribe { id, mut payload },
            ) => {
                let Some(data) = self.data().cloned() else {
                    return Some(match protocol {
                        Protocols::GraphqlWs => self.close(
                            WsCloseCode::InternalError,
                            "The handshake is not completed.",
                        ),
                        Protocols::GraphqlTransportWs => {
                            self.close(WsCloseCode::Unauthorized, "Unauthorized")
                        }
                    });
                };
                if id.len() > MAX_ID {
                    let code = WsCloseCode::invalid(protocol);
                    return Some(self.close(code, "The id is longer than 1024 bytes"));
                }
                if protocol == Protocols::GraphqlTransportWs && self.operations.contains(&id) {
                    return Some(self.close(
                        WsCloseCode::SubscriberExists,
                        "Subscriber for this id already exists",
                    ));
                }
                if self.is_closing {
                    self.operations.remove(&id);
                    let err =
                        ServerError::coded(ErrorCode::ServerShuttingDown, SHUTTING_DOWN, None);
                    return Some(ServerMessage::Error(protocol, &id, &[err]).into());
                }
                let max = self.limit(ConnectionLimit::Operations);
                if self.operations.len() >= max && !self.operations.contains(&id) {
                    return Some(self.refuse_operation(&id, ConnectionLimit::Operations));
                }
                let max_size = self.limit(ConnectionLimit::OperationsSize);
                let size = size_of_request(&payload);
                let beside = self.operations.size_beside(&id);
                if beside > 0 && beside.saturating_add(size.all()) > max_size {
                    // The older protocol replaces the one with this id, and nothing comes
                    // after the error.
                    self.operations.remove(&id);
                    return Some(self.refuse_operation(&id, ConnectionLimit::OperationsSize));
                }
                self.operations.remove(&id);
                let room = self.operations.room(size, max, max_size);
                payload.peers = Some(Arc::new(Peers::Connection(room.clone())));
                // A client gets one answer to a query, as it did not ask for more.
                payload.take_one_response();
                let responses = self.executor.execute_stream(payload, Some(data));
                self.operations.insert(id, room, responses);
            }
            (protocol, ClientMessage::Stop { id } | ClientMessage::Complete { id }) => {
                let stopped = self.operations.remove(&id);
                if stopped && protocol == Protocols::GraphqlWs {
                    return Some(ServerMessage::Complete(&id).into());
                }
            }
            (Protocols::GraphqlWs, ClientMessage::ConnectionTerminate) => {
                self.phase = Phase::Closed;
            }
            // Pong must be sent in response from the receiving party as soon as possible.
            (_, ClientMessage::Ping { payload }) => match &self.options.settings().on_ping {
                Some(callback) => {
                    self.ping_fut = Some(callback(self.data().map(|data| &**data), payload));
                }
                None => return Some(ServerMessage::Pong(None).into()),
            },
            (_, ClientMessage::Pong) => {}
        }
        None
    }

    /// Starts the timers of the options.
    pub(super) fn start(&mut self, timer: Arc<dyn RtTimer>) {
        self.timer = Some(timer.clone());
        let settings = self.options.settings();
        if let Phase::Waiting(init_timer) = &mut self.phase {
            *init_timer = (settings.connection_init_timeout).map(|timeout| timer.delay(timeout));
        }
        let interval = settings.keepalive_interval;
        let ticks: u32 = ticks(self.protocol).into();
        self.keepalive_timer = interval.map(|interval| Interval::new(timer, interval / ticks));
    }

    /// What there is to do each time the timer is ready. `is_read` says whether an answer
    /// of the client would have been seen.
    fn keep_alive(&mut self, is_read: bool) -> WsMessage {
        if !is_read {
            self.silent = 0;
        }
        if self.silent >= ticks(self.protocol) {
            return self.close(WsCloseCode::Timeout, "timeout");
        }
        self.silent += 1;
        match self.protocol {
            Protocols::GraphqlTransportWs => ServerMessage::Ping.into(),
            Protocols::GraphqlWs => {
                // There is nothing to keep alive before the connection is accepted.
                self.keepalive_due = self.data().is_some();
                WsMessage::Ping
            }
        }
    }

    /// What the connection is held to. The mode is that of its data, or else that of the
    /// schema.
    fn limit(&self, limit: ConnectionLimit) -> usize {
        let marked = self.data().and_then(|data| {
            let mode = data.get(&TypeId::of::<LimitMode>())?;
            mode.downcast_ref().copied()
        });
        let mode = marked.unwrap_or_else(|| self.executor.limit_mode());
        self.options.settings().limits.get(limit, mode)
    }

    /// Refuses an operation that goes beyond this limit.
    fn refuse_operation(&self, id: &str, limit: ConnectionLimit) -> WsMessage {
        let err = limit.error(self.limit(limit));
        ServerMessage::Error(self.protocol, id, &[err]).into()
    }

    /// The answer to the message that initialises the connection.
    fn initialised(&mut self, res: Result<Data>) -> WsMessage {
        match res {
            Ok(data) => {
                let mut all = std::mem::take(&mut self.connection_data);
                all.merge(data);
                if let Some(handle) = all.get(&TypeId::of::<WebSocketHandle>())
                    && let Some(handle) = handle.downcast_ref::<WebSocketHandle>()
                    && let Some(timer) = &self.timer
                {
                    self.ending = Some(Box::new(handle.watch(timer.clone())));
                }
                self.phase = Phase::Open(Arc::new(all));
                if self.protocol == Protocols::GraphqlWs
                    && let Some(keepalive_timer) = &mut self.keepalive_timer
                {
                    keepalive_timer.start();
                    self.keepalive_due = true;
                }
                ServerMessage::ConnectionAck.into()
            }
            Err(err) => self.refuse(WsCloseCode::Forbidden, &err.message),
        }
    }

    /// Ends the connection. The older protocol has a message for this, and the
    /// newer one the codes of the close frame.
    fn refuse(&mut self, code: WsCloseCode, reason: &str) -> WsMessage {
        match self.protocol {
            Protocols::GraphqlWs => {
                self.phase = Phase::Closed;
                ServerMessage::ConnectionError(reason).into()
            }
            Protocols::GraphqlTransportWs => self.close(code, reason),
        }
    }

    /// Ends the connection as the server stops.
    pub(super) fn go_away(&mut self) -> WsMessage {
        self.close(WsCloseCode::GoingAway, SHUTTING_DOWN)
    }

    /// Ends the connection by its [`WebSocketHandle`]. Its operations end now, however long
    /// the client takes for what it is sent last.
    pub(super) fn expire(&mut self, ended: Ended) -> WsMessage {
        self.operations = Operations::new();
        self.close(WsCloseCode::Forbidden, ended.reason())
    }

    fn close(&mut self, code: WsCloseCode, reason: &str) -> WsMessage {
        self.phase = Phase::Closed;
        close(code, reason)
    }
}

/// A close frame. It is a control frame, which can have 125 bytes with the code.
fn close(code: WsCloseCode, reason: &str) -> WsMessage {
    let end = reason.floor_char_boundary(123);
    WsMessage::Close(code, reason[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_reasons_fit_into_a_control_frame() {
        for (reason, length) in [
            ("a".repeat(123), 123),
            ("a".repeat(124), 123),
            // Two bytes each.
            ("\u{e9}".repeat(100), 122),
        ] {
            let (code, closed) = close(WsCloseCode::Forbidden, &reason).into_close().unwrap();
            assert_eq!((code.code(), closed.len()), (4403, length));
            assert!(reason.starts_with(&closed));
        }
    }
}
