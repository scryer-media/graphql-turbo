// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! WebSocket transport for subscription

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::Stream};
use graphql_turbo_value::json::{self, Limited, Refused};
use pin_project_lite::pin_project;
use serde_core::de::{Error as _, IgnoredAny, MapAccess, Visitor};

use crate::{
    AnyExecutor, Data, Error, ErrorCode, Executor, Request, Response, Result, ServerError, Value,
    budget::Peers,
    document_cache::size_of_request,
    http::{json_values::MAX_JSON_VALUES, operations::Operations},
    members::OneOf,
    runtime::Timer as RtTimer,
};

/// How many operations a connection has at once if nothing else is set. An idle
/// subscription takes about 1.3 KB beside what
/// [`DEFAULT_MAX_OPERATIONS_SIZE`] counts.
pub const DEFAULT_MAX_OPERATIONS: usize = 10_000;

/// About how many bytes the requests of the operations of a connection hold together if
/// nothing else is set: 64 MiB.
pub const DEFAULT_MAX_OPERATIONS_SIZE: usize = 64 * 1024 * 1024;

/// How long the id of an operation can be. Each message of it has the id again.
const MAX_ID: usize = 1_024;

/// How many messages a connection takes before it asks its operations again. A client
/// that sends without a pause would keep them from running otherwise.
const MESSAGES_AT_ONCE: usize = 128;

/// How long a server should wait for the message that initialises a connection.
/// The integrations do so by default.
pub const DEFAULT_CONNECTION_INIT_TIMEOUT: Duration = Duration::from_secs(3);

/// All known protocols based on WebSocket.
pub const ALL_WEBSOCKET_PROTOCOLS: [&str; 2] = ["graphql-transport-ws", "graphql-ws"];

/// An enum representing the various forms of a WebSocket message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
    /// A text WebSocket message
    Text(String),

    /// A close message with the close frame.
    Close(u16, String),
}

impl WsMessage {
    /// Returns the contained [WsMessage::Text] value, consuming the `self`
    /// value.
    ///
    /// Because this function may panic, its use is generally discouraged.
    ///
    /// # Panics
    ///
    /// Panics if the self value not equals [WsMessage::Text].
    pub fn unwrap_text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Close(_, _) => panic!("Not a text message"),
        }
    }

    /// Returns the contained [WsMessage::Close] value, consuming the `self`
    /// value.
    ///
    /// Because this function may panic, its use is generally discouraged.
    ///
    /// # Panics
    ///
    /// Panics if the self value not equals [WsMessage::Close].
    pub fn unwrap_close(self) -> (u16, String) {
        match self {
            Self::Close(code, msg) => (code, msg),
            Self::Text(_) => panic!("Not a close message"),
        }
    }
}

struct Timer {
    interval: Duration,
    rt_timer: Box<dyn RtTimer>,
    future: BoxFuture<'static, ()>,
}

impl Timer {
    #[inline]
    fn new<T>(rt_timer: T, interval: Duration) -> Self
    where
        T: RtTimer,
    {
        Self {
            interval,
            future: rt_timer.delay(interval),
            rt_timer: Box::new(rt_timer),
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.future = self.rt_timer.delay(self.interval);
    }
}

impl Stream for Timer {
    type Item = ();

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        match this.future.poll_unpin(cx) {
            Poll::Ready(_) => {
                this.reset();
                Poll::Ready(Some(()))
            }
            Poll::Pending => Poll::Pending,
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

/// A message of the client, or why it was not read.
type Received = Result<ClientMessage, Unread>;

enum Unread {
    Invalid(json::Error),
    /// It has too many values.
    TooLarge,
}

/// `max_values` is how many values it may have.
fn read(message: &[u8], max_values: usize) -> Received {
    let message = Limited::from_slice(message, max_values).map_err(|err| match err {
        Refused::TooManyValues => Unread::TooLarge,
        Refused::Json(err) => Unread::Invalid(err),
    })?;
    ClientMessage::parse(message).map_err(Unread::Invalid)
}

type OnInit = Box<dyn FnOnce(Value) -> BoxFuture<'static, Result<Data>> + Send>;
type OnPing = Box<
    dyn FnMut(Option<&Data>, Option<Value>) -> BoxFuture<'static, Result<Option<Value>>> + Send,
>;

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
    max_operations: usize,
    max_operations_size: usize,
    /// How many messages there were since the operations were asked. An answer to one of
    /// them ends a turn of the connection, but not this count.
    taken: usize,
    max_json_values: usize,
    protocol: Protocols,
    keepalive_timer: Option<Timer>,
    /// Until the message that initialises the connection is there.
    init_timer: Option<BoxFuture<'static, ()>>,
    /// Whether the next message is the first one that keeps the connection
    /// alive.
    keepalive_due: bool,
    close: bool,
}

/// What gives a connection the messages of the client.
type Messages<'a> = &'a mut dyn FnMut(&mut Context<'_>) -> Poll<Option<Received>>;

impl<S: Stream<Item = json::Result<ClientMessage>>> WebSocket<S> {
    /// Create a new websocket from [`ClientMessage`] stream.
    pub fn from_message_stream(executor: impl Executor, stream: S, protocol: Protocols) -> Self {
        WebSocket {
            stream,
            parse: |message, _| message.map_err(Unread::Invalid),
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
    /// NOTE: Only used for the `graphql-ws` protocol.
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
    /// One more is answered with an `error` message, which has the code
    /// [`ErrorCode::TooManyOperations`]. The connection and its other operations
    /// stay.
    #[must_use]
    pub fn max_operations(mut self, max: usize) -> Self {
        self.connection.max_operations = max;
        self
    }

    /// Sets about how many bytes the requests of the operations hold together,
    /// [`DEFAULT_MAX_OPERATIONS_SIZE`] by default.
    ///
    /// An operation holds its variables and its document until it ends. For the document
    /// 40 bytes are counted for each one of the query, which few documents take. One that
    /// a request names by its hash counts as if its text had been sent.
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

    /// Sets how a connection that is no longer used is noticed.
    ///
    /// With the `graphql-transport-ws` protocol the connection is closed if no
    /// message of the client comes in this time. With the older `graphql-ws`
    /// protocol the server sends a keep-alive message after it accepted the
    /// connection, and then each time this time has passed.
    #[must_use]
    pub fn keepalive_timeout<T>(mut self, timer: T, timeout: impl Into<Option<Duration>>) -> Self
    where
        T: RtTimer,
    {
        self.connection.keepalive_timer = timeout.into().map(|timeout| Timer::new(timer, timeout));
        self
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
            max_operations: DEFAULT_MAX_OPERATIONS,
            max_operations_size: DEFAULT_MAX_OPERATIONS_SIZE,
            taken: 0,
            max_json_values: MAX_JSON_VALUES,
            protocol,
            keepalive_timer: None,
            init_timer: None,
            keepalive_due: false,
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
                    Err(err) => self.refuse(1002, &err.message),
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

            match messages(cx) {
                Poll::Pending => break,
                Poll::Ready(None) => {
                    self.close = true;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Err(Unread::TooLarge))) => {
                    return Poll::Ready(Some(self.close(1009, "The message has too many values")));
                }
                Poll::Ready(Some(Err(Unread::Invalid(err)))) => {
                    let code = match self.protocol {
                        Protocols::SubscriptionsTransportWS => 1002,
                        Protocols::GraphQLWS => 4400,
                    };
                    return Poll::Ready(Some(self.close(code, &err.to_string())));
                }
                Poll::Ready(Some(Ok(message))) => {
                    if let Some(answer) = self.receive(message) {
                        return Poll::Ready(Some(answer));
                    }
                    if self.close {
                        return Poll::Ready(None);
                    }
                }
            }
        }

        // After the messages, so that one which came in time counts.
        if let Some(init_timer) = &mut self.init_timer
            && init_timer.poll_unpin(cx).is_ready()
        {
            self.init_timer = None;
            return Poll::Ready(Some(self.refuse(4408, "Connection initialisation timeout")));
        }

        // After the messages, for each of them starts its time again, and a new timer
        // wakes this task only once it was asked.
        //
        // The older protocol has nothing to keep alive before the connection is
        // accepted.
        if (self.protocol == Protocols::GraphQLWS || self.data.is_some())
            && let Some(keepalive_timer) = &mut self.keepalive_timer
            && let Poll::Ready(Some(())) = keepalive_timer.poll_next_unpin(cx)
        {
            return Poll::Ready(Some(match self.protocol {
                Protocols::SubscriptionsTransportWS => ServerMessage::KeepAlive.into(),
                Protocols::GraphQLWS => self.close(3008, "timeout"),
            }));
        }

        self.taken = 0;
        self.operations.poll(cx).map(|(id, response)| {
            let message = match response {
                Some(response) if response.is_request_error() => {
                    let is_refused = self.operations.is_refused(&id);
                    self.operations.remove(&id);
                    // There was no room for its document.
                    if is_refused {
                        return Some(self.too_many_operations(&id, Some("BYTES")));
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
        if self.protocol == Protocols::GraphQLWS
            && let Some(keepalive_timer) = &mut self.keepalive_timer
        {
            keepalive_timer.reset();
        }

        match (self.protocol, message) {
            (_, ClientMessage::ConnectionInit { payload }) => {
                self.init_timer = None;
                if std::mem::replace(&mut self.is_initialised, true) {
                    return Some(self.refuse(4429, "Too many initialisation requests"));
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
                return Some(self.close(4400, "This message is not one of graphql-transport-ws"));
            }
            (
                protocol,
                ClientMessage::Start { id, mut payload }
                | ClientMessage::Subscribe { id, mut payload },
            ) => {
                let Some(data) = self.data.clone() else {
                    return Some(match protocol {
                        Protocols::SubscriptionsTransportWS => {
                            self.close(1011, "The handshake is not completed.")
                        }
                        Protocols::GraphQLWS => self.close(4401, "Unauthorized"),
                    });
                };
                if id.len() > MAX_ID {
                    let code = match protocol {
                        Protocols::SubscriptionsTransportWS => 1002,
                        Protocols::GraphQLWS => 4400,
                    };
                    return Some(self.close(code, "The id is longer than 1024 bytes"));
                }
                if protocol == Protocols::GraphQLWS && self.operations.contains(&id) {
                    return Some(self.close(4409, "Subscriber for this id already exists"));
                }
                if self.operations.len() >= self.max_operations && !self.operations.contains(&id) {
                    return Some(self.too_many_operations(&id, None));
                }
                let size = size_of_request(&payload);
                let beside = self.operations.size_beside(&id);
                if beside > 0 && beside.saturating_add(size) > self.max_operations_size {
                    // The older protocol replaces the one with this id, and nothing comes
                    // after the error.
                    self.operations.remove(&id);
                    return Some(self.too_many_operations(&id, Some("BYTES")));
                }
                self.operations.remove(&id);
                let max = (self.max_operations, self.max_operations_size);
                let room = self.operations.room(size, max.0, max.1);
                payload.peers = Some(Arc::new(Peers::Connection(room.clone())));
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

    /// Refuses an operation for how many there are, or for a size with a unit.
    fn too_many_operations(&self, id: &str, unit: Option<&str>) -> WsMessage {
        let (max, what) = match unit {
            None => (self.max_operations, "operations at once"),
            Some(_) => (self.max_operations_size, "bytes in its operations"),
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
                    keepalive_timer.reset();
                    self.keepalive_due = true;
                }
                ServerMessage::ConnectionAck.into()
            }
            Err(err) => self.refuse(4403, &err.message),
        }
    }

    /// Ends the connection. The older protocol has a message for this, and the
    /// newer one the codes of the close frame.
    fn refuse(&mut self, code: u16, reason: &str) -> WsMessage {
        match self.protocol {
            Protocols::SubscriptionsTransportWS => {
                self.close = true;
                ServerMessage::ConnectionError(reason).into()
            }
            Protocols::GraphQLWS => self.close(code, reason),
        }
    }

    fn close(&mut self, code: u16, reason: &str) -> WsMessage {
        self.close = true;
        close(code, reason)
    }
}

/// A close frame. It is a control frame, which can have 125 bytes with the code.
fn close(code: u16, reason: &str) -> WsMessage {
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
    /// Returns the `Sec-WebSocket-Protocol` header value for the protocol
    pub fn sec_websocket_protocol(&self) -> &'static str {
        match self {
            Protocols::SubscriptionsTransportWS => "graphql-ws",
            Protocols::GraphQLWS => "graphql-transport-ws",
        }
    }
}

impl std::str::FromStr for Protocols {
    type Err = Error;

    fn from_str(protocol: &str) -> Result<Self, Self::Err> {
        if protocol.eq_ignore_ascii_case("graphql-ws") {
            Ok(Protocols::SubscriptionsTransportWS)
        } else if protocol.eq_ignore_ascii_case("graphql-transport-ws") {
            Ok(Protocols::GraphQLWS)
        } else {
            Err(Error::coded(
                crate::ErrorCode::BadRequest,
                format!("Unsupported Sec-WebSocket-Protocol: {}", protocol),
            ))
        }
    }
}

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
    ty: Option<&'static str>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a message is the usual case, and a box would be one more allocation for each"
)]
enum Read {
    Message(ClientMessage),
    /// It has this type, which came after the payload. So the payload was left out, and
    /// takes no memory until it is read as what it is.
    Again(&'static str),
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
        while let Some(name) = map.next_key_seed(OneOf(&["type", "id", "payload"]))? {
            match name {
                Some("type") if !has_type => {
                    let Some(known) = map.next_value_seed(OneOf(MESSAGES))? else {
                        return Err(A::Error::custom("a message of an unknown type"));
                    };
                    has_type = true;
                    ty = Some(known);
                }
                // It may be one of a message that has none.
                Some("id") if id.is_none() => id = Some(map.next_value::<Value>()?),
                Some("payload") if !has_payload => {
                    has_payload = true;
                    match ty {
                        Some("start" | "subscribe") => request = Some(map.next_value()?),
                        Some("connection_init" | "ping") => value = map.next_value()?,
                        // Nothing reads that of another one.
                        _ => {
                            skipped = ty.is_none();
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Some(name) => return Err(A::Error::duplicate_field(name)),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }

        let Some(ty) = ty else {
            return Err(A::Error::missing_field("type"));
        };
        if skipped && matches!(ty, "start" | "subscribe" | "connection_init" | "ping") {
            return Ok(Read::Again(ty));
        }
        let id = || match id {
            Some(Value::String(id)) => Ok(id),
            Some(_) => Err(A::Error::custom("the id is no string")),
            None => Err(A::Error::missing_field("id")),
        };
        let request = || request.ok_or_else(|| A::Error::missing_field("payload"));
        Ok(Read::Message(match ty {
            "connection_init" => ClientMessage::ConnectionInit { payload: value },
            "start" => ClientMessage::Start {
                id: id()?,
                payload: request()?,
            },
            "subscribe" => ClientMessage::Subscribe {
                id: id()?,
                payload: request()?,
            },
            "stop" => ClientMessage::Stop { id: id()? },
            "complete" => ClientMessage::Complete { id: id()? },
            "connection_terminate" => ClientMessage::ConnectionTerminate,
            "ping" => ClientMessage::Ping { payload: value },
            _ => ClientMessage::Pong { payload: None },
        }))
    }
}

/// The types of the messages of a client.
const MESSAGES: &[&str] = &[
    "connection_init",
    "start",
    "subscribe",
    "stop",
    "complete",
    "connection_terminate",
    "ping",
    "pong",
];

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
            let (code, closed) = close(4403, &reason).unwrap_close();
            assert_eq!((code, closed.len()), (4403, length));
            assert!(reason.starts_with(&closed));
        }
    }
}
