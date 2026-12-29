// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! WebSocket transport for subscription

use std::{
    any::TypeId,
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{FutureExt, future::BoxFuture, stream::Stream};
use graphql_turbo_value::json::{self, Limited, Refused};
use pin_project_lite::pin_project;
use serde_core::de::{Error as _, IgnoredAny, MapAccess, Visitor};

use crate::{
    AnyExecutor, Data, ErrorCode, Executor, LimitMode, Request, Response, Result, ServerError,
    Value,
    budget::Peers,
    document_cache::size_of_request,
    error_code::wire_names,
    http::{
        RequestHeaders, interval::Interval, json_values::MAX_JSON_VALUES, operations::Operations,
        request_options::text,
    },
    members::Named,
    runtime::Timer as RtTimer,
};

mod close;
mod options;
mod serve;
mod shutdown;

pub use close::WsCloseCode;
pub use options::{
    DEFAULT_MAX_FRAME_SIZE, DEFAULT_WRITE_TIMEOUT, WebSocketOptions, WebSocketRefusal,
};
pub use serve::{ServeWebSocket, WebSocketConnection, WsClosed, WsFrame, WsTransport};
pub use shutdown::{WebSocketShutdown, WebSocketsClosed};

/// How many operations a connection has at once if nothing else is set, with
/// [`LimitMode::Strict`].
pub const DEFAULT_MAX_OPERATIONS: usize = 200;

/// How many it has at least with [`LimitMode::SafeMax`]. An idle subscription takes about
/// 1.3 KB beside what [`DEFAULT_MAX_OPERATIONS_SIZE`] counts.
const SAFE_MAX_OPERATIONS: usize = 10_000;

/// About how many bytes the requests of the operations of a connection hold together if
/// nothing else is set: 64 MiB.
pub const DEFAULT_MAX_OPERATIONS_SIZE: usize = 64 * 1024 * 1024;

/// What a client is told once the server stops.
const SHUTTING_DOWN: &str = "The server is shutting down";

/// How long the id of an operation can be. Each message of it has the id again.
const MAX_ID: usize = 1_024;

/// How many messages a connection takes before it asks its operations again. A client
/// that sends without a pause would keep them from running otherwise.
const MESSAGES_AT_ONCE: usize = 128;

/// How long a server should wait for the message that initialises a connection.
/// The integrations do so by default.
pub const DEFAULT_CONNECTION_INIT_TIMEOUT: Duration = Duration::from_secs(3);

/// How often a server should ask whether the client is still there. The integrations do so
/// by default.
///
/// A proxy between the two closes a connection on which nothing was sent for some time.
/// That time has to be longer than this one.
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// All known protocols based on WebSocket.
/// The one that a server prefers is the first.
pub const ALL_WEBSOCKET_PROTOCOLS: [&str; 2] = [
    Protocols::PREFERRED[0].sec_websocket_protocol(),
    Protocols::PREFERRED[1].sec_websocket_protocol(),
];

/// An enum representing the various forms of a WebSocket message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
    /// A text WebSocket message
    Text(String),

    /// A close message with the close frame.
    Close(WsCloseCode, String),

    /// A ping frame without a payload. Only a
    /// [`WebSocketConnection`] has it.
    Ping,

    /// The answer to [`WsFrame::Ping`], with its payload. Only a
    /// [`WebSocketConnection`] has it.
    Pong(Bytes),
}

impl WsMessage {
    /// The text, if it is one.
    #[must_use]
    pub fn into_text(self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text),
            Self::Close(..) | Self::Ping | Self::Pong(_) => None,
        }
    }

    /// Why the connection is closed, if this closes it.
    #[must_use]
    pub fn into_close(self) -> Option<(WsCloseCode, String)> {
        match self {
            Self::Close(code, reason) => Some((code, reason)),
            Self::Text(_) | Self::Ping | Self::Pong(_) => None,
        }
    }
}

pin_project! {
    /// A GraphQL connection over websocket.
    ///
    /// # References
    ///
    /// - [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
    /// - [graphql-ws](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md)
    pub struct WebSocket<S: Stream> {
        #[pin]
        stream: S,
        parse: fn(S::Item, usize) -> Received,
        connection: Connection,
    }
}

/// What came from the client.
#[allow(
    clippy::large_enum_variant,
    reason = "a message is the usual case, and a box would be one more allocation for each"
)]
enum Received {
    Message(ClientMessage),
    Invalid(json::Error),
    /// It has too many values.
    TooManyValues,
    /// It has too many bytes.
    TooLarge,
    Ping(Bytes),
    /// Only says that the client is there.
    Alive,
    /// The client closes the connection.
    Close,
}

impl From<json::Result<ClientMessage>> for Received {
    fn from(message: json::Result<ClientMessage>) -> Self {
        match message {
            Ok(message) => Self::Message(message),
            Err(err) => Self::Invalid(err),
        }
    }
}

/// `max_values` is how many values it may have.
fn read(message: &[u8], max_values: usize) -> Received {
    match Limited::from_slice(message, max_values) {
        Ok(message) => ClientMessage::parse(message).into(),
        Err(Refused::TooManyValues) => Received::TooManyValues,
        Err(Refused::Json(err)) => Received::Invalid(err),
    }
}

type OnInit = Box<dyn FnOnce(Value) -> BoxFuture<'static, Result<Data>> + Send>;
type OnPing = Box<
    dyn FnMut(Option<&Data>, Option<Value>) -> BoxFuture<'static, Result<Option<Value>>> + Send,
>;

/// Which limit of its operations a connection has reached.
enum OperationsLimit {
    Count,
    Bytes,
}

/// What a connection has beside the messages of the client. It is compiled once,
/// in this crate.
struct Connection {
    executor: AnyExecutor,
    /// Without one the client is let in, and has no data of its own.
    on_connection_init: Option<OnInit>,
    /// Without one the answer has no payload.
    on_ping: Option<OnPing>,
    /// Whether the message that initialises the connection was there.
    is_initialised: bool,
    init_fut: Option<BoxFuture<'static, Result<Data>>>,
    ping_fut: Option<BoxFuture<'static, Result<Option<Value>>>>,
    connection_data: Option<Data>,
    data: Option<Arc<Data>>,
    operations: Operations,
    /// What was set. See [`Self::most_operations`].
    max_operations: Option<usize>,
    max_operations_size: usize,
    /// How many messages there were since the operations were asked. An answer to one of
    /// them ends a turn of the connection, but not this count.
    taken: usize,
    max_json_values: usize,
    protocol: Protocols,
    /// Of the whole interval, or with the older protocol of half of it.
    keepalive_timer: Option<Interval>,
    /// How often the timer was ready since something came from the client.
    silent: u8,
    /// Whether the messages are frames. Then the client can be asked with one, and each of
    /// its frames says that it is there.
    has_frames: bool,
    /// Until the message that initialises the connection is there.
    init_timer: Option<BoxFuture<'static, ()>>,
    /// Whether the next message is the first one that keeps the connection
    /// alive.
    keepalive_due: bool,
    /// Whether the server stops. The connection is closed then once it has no operations.
    is_closing: bool,
    close: bool,
}

/// What gives a connection the messages of the client.
type Messages<'a> = &'a mut dyn FnMut(&mut Context<'_>) -> Poll<Option<Received>>;

impl<S: Stream<Item = json::Result<ClientMessage>>> WebSocket<S> {
    /// Create a new websocket from [`ClientMessage`] stream.
    pub fn from_message_stream(executor: impl Executor, stream: S, protocol: Protocols) -> Self {
        WebSocket {
            stream,
            parse: |message, _| message.into(),
            connection: Connection::new(executor.into_any(), protocol),
        }
    }
}

impl<S: Stream> WebSocket<S> {
    /// Create a new websocket from bytes stream.
    pub fn new(executor: impl Executor, stream: S, protocol: Protocols) -> Self
    where
        S::Item: AsRef<[u8]>,
    {
        WebSocket {
            stream,
            parse: |message, max_values| read(message.as_ref(), max_values),
            connection: Connection::new(executor.into_any(), protocol),
        }
    }

    /// The stream of the messages of the client, for a transport that sends with
    /// the same object.
    pub fn stream_mut(self: Pin<&mut Self>) -> Pin<&mut S> {
        self.project().stream
    }

    /// Specify a connection data.
    ///
    /// This data usually comes from HTTP requests.
    /// The data that [`on_connection_init`](Self::on_connection_init) returns is
    /// added to it, and takes the place of what has the same type.
    #[must_use]
    pub fn connection_data(mut self, data: Data) -> Self {
        self.connection.connection_data = Some(data);
        self
    }

    /// Specify a connection initialize callback function.
    ///
    /// This function if present, will be called with the data sent by the
    /// client in the [`GQL_CONNECTION_INIT` message](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md#gql_connection_init).
    /// From that point on the returned data will be accessible to all requests.
    #[must_use]
    pub fn on_connection_init<F, R>(mut self, callback: F) -> Self
    where
        F: FnOnce(Value) -> R + Send + 'static,
        R: Future<Output = Result<Data>> + Send + 'static,
    {
        self.connection.on_connection_init =
            Some(Box::new(move |payload| Box::pin(callback(payload))));
        self
    }

    /// Specify a ping callback function.
    ///
    /// This function if present, will be called with the data sent by the
    /// client in the [`Ping` message](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#ping).
    ///
    /// The function should return the data to be sent in the [`Pong` message](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong).
    ///
    /// Both protocols can send one. An error ends the connection.
    #[must_use]
    pub fn on_ping<F, R>(mut self, callback: F) -> Self
    where
        F: FnOnce(Option<&Data>, Option<Value>) -> R + Send + Clone + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        self.connection.on_ping = Some(Box::new(move |data, payload| {
            Box::pin(callback.clone()(data, payload))
        }));
        self
    }

    /// Closes the connection if the client does not send the message that
    /// initialises it in this time, which starts now.
    ///
    /// Without this a client can hold a connection that does nothing.
    /// [`DEFAULT_CONNECTION_INIT_TIMEOUT`] is a good value.
    #[must_use]
    pub fn connection_init_timeout<T>(
        mut self,
        timer: T,
        timeout: impl Into<Option<Duration>>,
    ) -> Self
    where
        T: RtTimer,
    {
        self.connection.init_timer = timeout.into().map(|timeout| timer.delay(timeout));
        self
    }

    /// Sets how many operations the connection has at once,
    /// [`DEFAULT_MAX_OPERATIONS`] by default.
    ///
    /// A connection with [`LimitMode::SafeMax`] has the larger of this and 10,000. The mode
    /// is that in the data of the connection, or else that of the schema.
    ///
    /// One more is answered with an `error` message, which has the code
    /// [`ErrorCode::TooManyOperations`]. The connection and its other operations
    /// stay.
    #[must_use]
    pub fn max_operations(mut self, max: usize) -> Self {
        self.connection.max_operations = Some(max);
        self
    }

    /// Sets about how many bytes the requests of the operations hold together,
    /// [`DEFAULT_MAX_OPERATIONS_SIZE`] by default.
    ///
    /// An operation holds its variables and its document until it ends. For the document
    /// 40 bytes are counted for each one of the query, which few documents take. One that
    /// a request names by its hash counts as if its text had been sent. One that several
    /// operations of the connection share counts once, but there has to be room for all of it
    /// when an operation starts.
    ///
    /// One more is refused as with [`max_operations`](Self::max_operations). An operation
    /// that is the only one is never refused for its size, as
    /// [`max_json_size`](crate::http::RequestOptions::max_json_size) limits it already.
    #[must_use]
    pub fn max_operations_size(mut self, max: usize) -> Self {
        self.connection.max_operations_size = max;
        self
    }

    /// Sets how many values a message of the client has, as
    /// [`RequestOptions::max_json_values`](crate::http::RequestOptions::max_json_values)
    /// does for a body, and with the same default. The connection is closed with the code
    /// 1009 when one has more.
    #[must_use]
    pub fn max_json_values(mut self, max: usize) -> Self {
        self.connection.max_json_values = max;
        self
    }

    /// Asks the client whether it is still there each time this interval has passed, and
    /// closes the connection with the code 3008 if nothing at all came from it until the
    /// next time. `None` does neither, which is the default here.
    /// [`DEFAULT_KEEPALIVE_INTERVAL`] is a good value, and the integrations have it by
    /// default.
    ///
    /// With the `graphql-transport-ws` protocol the server sends a `ping` message, and any
    /// message of the client is an answer.
    ///
    /// With the older `graphql-ws` protocol it sends a `ka` message when the connection is
    /// accepted, and then twice in each interval: its clients take a connection for a dead
    /// one without them, some of them after 30 seconds. No client answers to it, so a
    /// [`WebSocketConnection`] sends a ping frame as well, and
    /// only such a one is closed.
    #[must_use]
    pub fn keepalive_interval<T>(mut self, timer: T, interval: impl Into<Option<Duration>>) -> Self
    where
        T: RtTimer,
    {
        self.connection
            .keep_alive_each(Arc::new(timer), interval.into());
        self
    }
}

/// How often the timer is ready in each interval.
const fn ticks(protocol: Protocols) -> u8 {
    match protocol {
        Protocols::SubscriptionsTransportWS => 2,
        Protocols::GraphQLWS => 1,
    }
}

impl<S: Stream> Stream for WebSocket<S> {
    type Item = WsMessage;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        let mut this = self.project();
        let parse = *this.parse;
        let max_values = this.connection.max_json_values;
        this.connection.poll(
            &mut |cx| {
                this.stream
                    .as_mut()
                    .poll_next(cx)
                    .map(|item| item.map(|item| parse(item, max_values)))
            },
            cx,
        )
    }
}

impl Connection {
    fn new(executor: AnyExecutor, protocol: Protocols) -> Self {
        Self {
            executor,
            on_connection_init: None,
            on_ping: None,
            is_initialised: false,
            init_fut: None,
            ping_fut: None,
            connection_data: None,
            data: None,
            operations: Operations::new(),
            max_operations: None,
            max_operations_size: DEFAULT_MAX_OPERATIONS_SIZE,
            taken: 0,
            max_json_values: MAX_JSON_VALUES,
            protocol,
            keepalive_timer: None,
            silent: 0,
            has_frames: false,
            init_timer: None,
            keepalive_due: false,
            is_closing: false,
            close: false,
        }
    }

    fn poll(&mut self, messages: Messages<'_>, cx: &mut Context<'_>) -> Poll<Option<WsMessage>> {
        if self.close {
            return Poll::Ready(None);
        }

        if self.keepalive_due {
            self.keepalive_due = false;
            return Poll::Ready(Some(ServerMessage::KeepAlive.into()));
        }

        // Whether all that came from the client was looked at.
        let mut is_read = false;
        loop {
            if let Some(init_fut) = &mut self.init_fut
                && let Poll::Ready(res) = init_fut.poll_unpin(cx)
            {
                self.init_fut = None;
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
                || (self.init_fut.is_some() && self.protocol == Protocols::SubscriptionsTransportWS)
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
                    self.close = true;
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
                    if self.close {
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
        if let Some(init_timer) = &mut self.init_timer
            && init_timer.poll_unpin(cx).is_ready()
        {
            self.init_timer = None;
            return Poll::Ready(Some(self.refuse(
                WsCloseCode::InitTimeout,
                "Connection initialisation timeout",
            )));
        }

        // After the messages, so that an answer which came in time counts.
        if let Some(keepalive_timer) = &mut self.keepalive_timer
            && keepalive_timer.poll(cx).is_ready()
            && let Some(message) = self.keep_alive(is_read)
        {
            if self.keepalive_due {
                cx.waker().wake_by_ref();
            }
            return Poll::Ready(Some(message));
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
                        return Some(self.too_many_operations(&id, OperationsLimit::Bytes));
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
                self.init_timer = None;
                if std::mem::replace(&mut self.is_initialised, true) {
                    return Some(self.refuse(
                        WsCloseCode::TooManyInits,
                        "Too many initialisation requests",
                    ));
                }
                match self.on_connection_init.take() {
                    Some(callback) => {
                        self.init_fut = Some(callback(payload.unwrap_or_default()));
                    }
                    None => return Some(self.initialised(Ok(Data::default()))),
                }
            }
            (
                Protocols::GraphQLWS,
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
                let Some(data) = self.data.clone() else {
                    return Some(match protocol {
                        Protocols::SubscriptionsTransportWS => self.close(
                            WsCloseCode::InternalError,
                            "The handshake is not completed.",
                        ),
                        Protocols::GraphQLWS => {
                            self.close(WsCloseCode::Unauthorized, "Unauthorized")
                        }
                    });
                };
                if id.len() > MAX_ID {
                    let code = WsCloseCode::invalid(protocol);
                    return Some(self.close(code, "The id is longer than 1024 bytes"));
                }
                if protocol == Protocols::GraphQLWS && self.operations.contains(&id) {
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
                if self.operations.len() >= self.most_operations() && !self.operations.contains(&id)
                {
                    return Some(self.too_many_operations(&id, OperationsLimit::Count));
                }
                let size = size_of_request(&payload);
                let beside = self.operations.size_beside(&id);
                if beside > 0 && beside.saturating_add(size.all()) > self.max_operations_size {
                    // The older protocol replaces the one with this id, and nothing comes
                    // after the error.
                    self.operations.remove(&id);
                    return Some(self.too_many_operations(&id, OperationsLimit::Bytes));
                }
                self.operations.remove(&id);
                let max = (self.most_operations(), self.max_operations_size);
                let room = self.operations.room(size, max.0, max.1);
                payload.peers = Some(Arc::new(Peers::Connection(room.clone())));
                // A client gets one answer to a query, as it did not ask for more.
                #[cfg(feature = "incremental-delivery")]
                {
                    payload.accept_parts = false;
                }
                let responses = self.executor.execute_stream(payload, Some(data));
                self.operations.insert(id, room, responses);
            }
            (protocol, ClientMessage::Stop { id } | ClientMessage::Complete { id }) => {
                let stopped = self.operations.remove(&id);
                if stopped && protocol == Protocols::SubscriptionsTransportWS {
                    return Some(ServerMessage::Complete(&id).into());
                }
            }
            (Protocols::SubscriptionsTransportWS, ClientMessage::ConnectionTerminate) => {
                self.close = true;
            }
            // Pong must be sent in response from the receiving party as soon as possible.
            (_, ClientMessage::Ping { payload }) => match &mut self.on_ping {
                Some(callback) => {
                    self.ping_fut = Some(callback(self.data.as_deref(), payload));
                }
                None => return Some(ServerMessage::Pong(None).into()),
            },
            (_, ClientMessage::Pong { .. }) => {}
        }
        None
    }

    fn keep_alive_each(&mut self, timer: Arc<dyn RtTimer>, interval: Option<Duration>) {
        let ticks: u32 = ticks(self.protocol).into();
        self.keepalive_timer = interval.map(|interval| Interval::new(timer, interval / ticks));
    }

    /// What there is to do each time the timer is ready. `is_read` says whether an answer
    /// of the client would have been seen.
    fn keep_alive(&mut self, is_read: bool) -> Option<WsMessage> {
        let has_answers = self.has_frames || self.protocol == Protocols::GraphQLWS;
        if !is_read {
            self.silent = 0;
        }
        if has_answers && self.silent >= ticks(self.protocol) {
            return Some(self.close(WsCloseCode::Timeout, "timeout"));
        }
        self.silent += 1;
        match self.protocol {
            Protocols::GraphQLWS => Some(ServerMessage::Ping.into()),
            Protocols::SubscriptionsTransportWS => {
                // There is nothing to keep alive before the connection is accepted.
                self.keepalive_due = self.data.is_some();
                if self.has_frames {
                    return Some(WsMessage::Ping);
                }
                std::mem::take(&mut self.keepalive_due).then(|| ServerMessage::KeepAlive.into())
            }
        }
    }

    /// How many operations there are at once.
    fn most_operations(&self) -> usize {
        let marked = self.data.as_ref().and_then(|data| {
            let mode = data.get(&TypeId::of::<LimitMode>())?;
            mode.downcast_ref().copied()
        });
        match marked.unwrap_or_else(|| self.executor.limit_mode()) {
            LimitMode::Strict => self.max_operations.unwrap_or(DEFAULT_MAX_OPERATIONS),
            LimitMode::SafeMax => self.max_operations.unwrap_or(0).max(SAFE_MAX_OPERATIONS),
        }
    }

    /// Refuses an operation that passes this limit.
    fn too_many_operations(&self, id: &str, limit: OperationsLimit) -> WsMessage {
        let (max, what, unit) = match limit {
            OperationsLimit::Count => (self.most_operations(), "operations at once", None),
            OperationsLimit::Bytes => (
                self.max_operations_size,
                "bytes in its operations",
                Some("BYTES"),
            ),
        };
        let message = format!("The connection has more than `{max}` {what}");
        let mut err = ServerError::coded(ErrorCode::TooManyOperations, message, None)
            .with_extension("limit", max);
        if let Some(unit) = unit {
            err = err.with_extension("unit", unit);
        }
        ServerMessage::Error(self.protocol, id, &[err]).into()
    }

    /// The answer to the message that initialises the connection.
    fn initialised(&mut self, res: Result<Data>) -> WsMessage {
        match res {
            Ok(data) => {
                let mut ctx_data = self.connection_data.take().unwrap_or_default();
                ctx_data.merge(data);
                self.data = Some(Arc::new(ctx_data));
                if self.protocol == Protocols::SubscriptionsTransportWS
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
            Protocols::SubscriptionsTransportWS => {
                self.close = true;
                ServerMessage::ConnectionError(reason).into()
            }
            Protocols::GraphQLWS => self.close(code, reason),
        }
    }

    /// Ends the connection as the server stops.
    fn go_away(&mut self) -> WsMessage {
        self.close(WsCloseCode::GoingAway, SHUTTING_DOWN)
    }

    fn close(&mut self, code: WsCloseCode, reason: &str) -> WsMessage {
        self.close = true;
        close(code, reason)
    }
}

/// A close frame. It is a control frame, which can have 125 bytes with the code.
fn close(code: WsCloseCode, reason: &str) -> WsMessage {
    let end = reason.floor_char_boundary(123);
    WsMessage::Close(code, reason[..end].to_string())
}

/// Specification of which GraphQL Over WebSockets protocol is being utilized
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub enum Protocols {
    /// [subscriptions-transport-ws protocol](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md).
    SubscriptionsTransportWS,
    /// [graphql-ws protocol](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md).
    GraphQLWS,
}

impl Protocols {
    /// All of them, and the one that a server prefers first.
    const PREFERRED: [Self; 2] = [Self::GraphQLWS, Self::SubscriptionsTransportWS];

    /// The protocol to use with a client, from the headers of its HTTP request. Of those
    /// that it names in `Sec-WebSocket-Protocol` this is the first one of
    /// [`ALL_WEBSOCKET_PROTOCOLS`], so the newer one if it has both.
    pub fn negotiate(headers: &impl RequestHeaders) -> Option<Self> {
        let mut preferred = Self::PREFERRED.into_iter();
        preferred.find(|protocol| protocol.is_offered(&mut headers.iter()))
    }

    fn is_offered(self, headers: &mut dyn Iterator<Item = (&str, &[u8])>) -> bool {
        headers
            .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-protocol"))
            .filter_map(|(_, value)| text(value))
            .flat_map(|value| value.split(','))
            .any(|name| self.is_named(name.trim()))
    }

    fn is_named(self, name: &str) -> bool {
        name.eq_ignore_ascii_case(self.sec_websocket_protocol())
    }

    /// Returns the `Sec-WebSocket-Protocol` header value for the protocol
    #[must_use]
    pub const fn sec_websocket_protocol(&self) -> &'static str {
        match self {
            Protocols::SubscriptionsTransportWS => "graphql-ws",
            Protocols::GraphQLWS => "graphql-transport-ws",
        }
    }
}

impl std::str::FromStr for Protocols {
    type Err = UnknownWebSocketProtocol;

    fn from_str(protocol: &str) -> Result<Self, Self::Err> {
        let mut known = Self::PREFERRED.into_iter();
        let known = known.find(|known| known.is_named(protocol));
        known.ok_or(UnknownWebSocketProtocol)
    }
}

/// The text is the name of no protocol of
/// [`ALL_WEBSOCKET_PROTOCOLS`](crate::http::ALL_WEBSOCKET_PROTOCOLS). It is not in here, as a
/// client may have chosen it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownWebSocketProtocol;

impl fmt::Display for UnknownWebSocketProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("`Sec-WebSocket-Protocol` has to be `graphql-transport-ws` or `graphql-ws`")
    }
}

impl std::error::Error for UnknownWebSocketProtocol {}

/// A websocket message received from the client
#[allow(clippy::large_enum_variant)] // Request is at fault
pub enum ClientMessage {
    /// A new connection
    ConnectionInit {
        /// Optional init payload from the client
        payload: Option<Value>,
    },
    /// The start of an operation in the `graphql-ws` protocol
    Start {
        /// Message ID
        id: String,
        /// The GraphQL Request - this can be modified by protocol implementors
        /// to add files uploads.
        payload: Request,
    },
    /// The start of an operation in the `graphql-transport-ws` protocol
    Subscribe {
        /// Message ID
        id: String,
        /// The GraphQL Request - this can be modified by protocol implementors
        /// to add files uploads.
        payload: Request,
    },
    /// The end of an operation in the `graphql-ws` protocol
    Stop {
        /// Message ID
        id: String,
    },
    /// The end of an operation in the `graphql-transport-ws` protocol
    Complete {
        /// Message ID
        id: String,
    },
    /// Connection terminated by the client, in the `graphql-ws` protocol
    ConnectionTerminate,
    /// Useful for detecting failed connections, displaying latency metrics or
    /// other types of network probing.
    ///
    /// Reference: <https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#ping>
    Ping {
        /// Additional details about the ping.
        payload: Option<Value>,
    },
    /// The response to the Ping message.
    ///
    /// Reference: <https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong>
    Pong {
        /// Additional details about the pong. Always `None` in a message that was
        /// read, as nothing needs them.
        payload: Option<Value>,
    },
}

/// Reads a message, whose type says what its payload is.
struct Message {
    /// The type, if the message was read before and the payload came first.
    ty: Option<MessageType>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a message is the usual case, and a box would be one more allocation for each"
)]
enum Read {
    Message(ClientMessage),
    /// It has this type, which came after the payload. So the payload was left out, and
    /// takes no memory until it is read as what it is.
    Again(MessageType),
}

impl<'de> Visitor<'de> for Message {
    type Value = Read;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a message")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Read, A::Error> {
        let mut ty = self.ty;
        let (mut has_type, mut has_payload, mut skipped) = (false, false, false);
        let (mut id, mut request, mut value) = (None, None, None);
        while let Some(name) = map.next_key_seed(Named(Member::from_wire))? {
            match name {
                Some(Member::Type) if !has_type => {
                    let Some(known) = map.next_value_seed(Named(MessageType::from_wire))? else {
                        return Err(A::Error::custom("a message of an unknown type"));
                    };
                    has_type = true;
                    ty = Some(known);
                }
                // It may be one of a message that has none.
                Some(Member::Id) if id.is_none() => id = Some(map.next_value::<Value>()?),
                Some(Member::Payload) if !has_payload => {
                    has_payload = true;
                    match ty {
                        Some(MessageType::Start | MessageType::Subscribe) => {
                            request = Some(map.next_value()?);
                        }
                        Some(MessageType::ConnectionInit | MessageType::Ping) => {
                            value = map.next_value()?;
                        }
                        // Nothing reads that of another one.
                        Some(
                            MessageType::Stop
                            | MessageType::Complete
                            | MessageType::ConnectionTerminate
                            | MessageType::Pong,
                        )
                        | None => {
                            skipped = ty.is_none();
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Some(name) => return Err(A::Error::duplicate_field(name.as_str())),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }

        let Some(ty) = ty else {
            return Err(A::Error::missing_field("type"));
        };
        let has_payload = match ty {
            MessageType::Start
            | MessageType::Subscribe
            | MessageType::ConnectionInit
            | MessageType::Ping => true,
            MessageType::Stop
            | MessageType::Complete
            | MessageType::ConnectionTerminate
            | MessageType::Pong => false,
        };
        if skipped && has_payload {
            return Ok(Read::Again(ty));
        }
        let id = || match id {
            Some(Value::String(id)) => Ok(id),
            Some(_) => Err(A::Error::custom("the id is no string")),
            None => Err(A::Error::missing_field("id")),
        };
        let request = || request.ok_or_else(|| A::Error::missing_field("payload"));
        Ok(Read::Message(match ty {
            MessageType::ConnectionInit => ClientMessage::ConnectionInit { payload: value },
            MessageType::Start => ClientMessage::Start {
                id: id()?,
                payload: request()?,
            },
            MessageType::Subscribe => ClientMessage::Subscribe {
                id: id()?,
                payload: request()?,
            },
            MessageType::Stop => ClientMessage::Stop { id: id()? },
            MessageType::Complete => ClientMessage::Complete { id: id()? },
            MessageType::ConnectionTerminate => ClientMessage::ConnectionTerminate,
            MessageType::Ping => ClientMessage::Ping { payload: value },
            MessageType::Pong => ClientMessage::Pong { payload: None },
        }))
    }
}

wire_names! {
    /// The type of a message of a client.
    MessageType;
    ConnectionInit = "connection_init",
    Start = "start",
    Subscribe = "subscribe",
    Stop = "stop",
    Complete = "complete",
    ConnectionTerminate = "connection_terminate",
    Ping = "ping",
    Pong = "pong",
}

wire_names! {
    /// What a message of a client is made of.
    Member;
    Type = "type",
    Id = "id",
    Payload = "payload",
}

impl ClientMessage {
    /// Creates a ClientMessage from an array of bytes
    pub fn from_bytes<T>(message: T) -> json::Result<Self>
    where
        T: AsRef<[u8]>,
    {
        Self::parse(Limited::with_any_values(message.as_ref())?)
    }

    fn parse(message: Limited<'_>) -> json::Result<Self> {
        let mut ty = None;
        loop {
            match message.read(Message { ty })? {
                Read::Message(message) => return Ok(message),
                Read::Again(known) => ty = Some(known),
            }
        }
    }
}

/// A message to the client.
enum ServerMessage<'a> {
    /// Why the connection could not be made.
    ConnectionError(&'a str),
    ConnectionAck,
    /// The next response of the subscription with this id.
    Next(Protocols, &'a str, Response),
    /// Why the operation with this id was not executed. Nothing comes after it.
    Error(Protocols, &'a str, &'a [ServerError]),
    /// The end of the operation with this id.
    Complete(&'a str),
    /// Only says that the connection is alive.
    KeepAlive,
    /// Asks the client whether it is there.
    Ping,
    /// The response to the Ping message.
    ///
    /// https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md#pong
    Pong(Option<&'a Value>),
}

impl ServerMessage<'_> {
    fn into_json(self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::ConnectionError(message) => {
                out.extend_from_slice(b"{\"type\":\"connection_error\",\"payload\":{\"message\":");
                json::write_str(&mut out, message);
                out.push(b'}');
            }
            Self::ConnectionAck => out.extend_from_slice(b"{\"type\":\"connection_ack\""),
            Self::Next(protocol, id, response) => {
                // Mostly exactly as long as the message.
                let around = r#"{"type":"next","id":"","payload":{"data":}}"#.len();
                out.reserve_exact(around + id.len() + response.json_size_hint());
                out.extend_from_slice(match protocol {
                    Protocols::SubscriptionsTransportWS => b"{\"type\":\"data\",\"id\":",
                    Protocols::GraphQLWS => b"{\"type\":\"next\",\"id\":",
                });
                json::write_str(&mut out, id);
                out.extend_from_slice(b",\"payload\":");
                return response.into_json_between(out, b"}");
            }
            Self::Error(protocol, id, errors) => {
                out.extend_from_slice(b"{\"type\":\"error\",\"id\":");
                json::write_str(&mut out, id);
                out.extend_from_slice(b",\"payload\":");
                match (protocol, errors) {
                    (Protocols::SubscriptionsTransportWS, [error, ..]) => {
                        error.write_json(&mut out);
                    }
                    _ => json::write_list(&mut out, errors, |out, error| error.write_json(out)),
                }
            }
            Self::KeepAlive => out.extend_from_slice(b"{\"type\":\"ka\""),
            Self::Ping => out.extend_from_slice(b"{\"type\":\"ping\""),
            Self::Complete(id) => {
                out.extend_from_slice(b"{\"type\":\"complete\",\"id\":");
                json::write_str(&mut out, id);
            }
            Self::Pong(payload) => {
                out.extend_from_slice(b"{\"type\":\"pong\"");
                if let Some(payload) = payload {
                    out.extend_from_slice(b",\"payload\":");
                    payload.write_json(&mut out);
                }
            }
        }
        out.push(b'}');
        out
    }
}

impl From<ServerMessage<'_>> for WsMessage {
    fn from(message: ServerMessage<'_>) -> Self {
        // It is made of strings, so this never has to replace anything.
        WsMessage::Text(
            String::from_utf8(message.into_json())
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value;

    #[test]
    fn server_messages() {
        let response = || Response::new(value!({"a": 1}));
        let errors = [ServerError::new("a", None), ServerError::new("b", None)];
        let (transport, graphql) = (Protocols::SubscriptionsTransportWS, Protocols::GraphQLWS);
        for (message, json) in [
            (
                ServerMessage::ConnectionError("no \"token\""),
                r#"{"type":"connection_error","payload":{"message":"no \"token\""}}"#,
            ),
            (ServerMessage::ConnectionAck, r#"{"type":"connection_ack"}"#),
            (
                ServerMessage::Next(transport, "\"", response()),
                r#"{"type":"data","id":"\"","payload":{"data":{"a":1}}}"#,
            ),
            (
                ServerMessage::Next(graphql, "1", response()),
                r#"{"type":"next","id":"1","payload":{"data":{"a":1}}}"#,
            ),
            (
                ServerMessage::Error(transport, "1", &errors),
                r#"{"type":"error","id":"1","payload":{"message":"a"}}"#,
            ),
            (
                ServerMessage::Error(graphql, "1", &errors),
                r#"{"type":"error","id":"1","payload":[{"message":"a"},{"message":"b"}]}"#,
            ),
            (ServerMessage::KeepAlive, r#"{"type":"ka"}"#),
            (
                ServerMessage::Complete("1"),
                r#"{"type":"complete","id":"1"}"#,
            ),
            (ServerMessage::Pong(None), r#"{"type":"pong"}"#),
            (
                ServerMessage::Pong(Some(&value!({"at": [1.5, null]}))),
                r#"{"type":"pong","payload":{"at":[1.5,null]}}"#,
            ),
        ] {
            assert_eq!(WsMessage::from(message), WsMessage::Text(json.to_string()));
        }
    }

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
