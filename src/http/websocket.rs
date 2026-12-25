//! WebSocket transport for subscription

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{
    FutureExt, StreamExt,
    future::{BoxFuture, Ready},
    stream::{BoxStream, Stream},
};
use graphql_turbo_value::json;
use pin_project_lite::pin_project;
use serde::Deserialize;

use crate::{
    Data, Error, ErrorCode, Executor, Request, Response, Result, ServerError, Value, hash::HashMap,
    runtime::Timer as RtTimer,
};

/// How many operations a connection has at once if nothing else is set.
pub const DEFAULT_MAX_OPERATIONS: usize = 1_000;

/// How long the id of an operation can be. Each message of it has the id again.
const MAX_ID: usize = 1_024;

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
    pub struct WebSocket<S, E, OnInit, OnPing> {
        on_connection_init: Option<OnInit>,
        on_ping: OnPing,
        executor: E,
        #[pin]
        stream: S,
        connection: Connection,
    }
}

/// What a connection has that does not depend on the types of a [`WebSocket`].
struct Connection {
    init_fut: Option<BoxFuture<'static, Result<Data>>>,
    ping_fut: Option<BoxFuture<'static, Result<Option<Value>>>>,
    connection_data: Option<Data>,
    data: Option<Arc<Data>>,
    streams: HashMap<String, BoxStream<'static, Response>>,
    /// The place of the operation that is asked first, after the one that had the
    /// last response. Else one that always has a response would be the only one.
    turn: usize,
    max_operations: usize,
    protocol: Protocols,
    keepalive_timer: Option<Timer>,
    /// Until the message that initialises the connection is there.
    init_timer: Option<BoxFuture<'static, ()>>,
    /// Whether the next message is the first one that keeps the connection
    /// alive.
    keepalive_due: bool,
    close: bool,
}

/// What a connection needs of the types of a [`WebSocket`]. All else is
/// compiled once, in this crate.
trait Host {
    fn poll_message(&mut self, cx: &mut Context<'_>) -> Poll<Option<json::Result<ClientMessage>>>;

    /// `None` if the connection was initialised before.
    fn init(&mut self, payload: Value) -> Option<BoxFuture<'static, Result<Data>>>;

    fn ping(
        &mut self,
        data: Option<&Data>,
        payload: Option<Value>,
    ) -> BoxFuture<'static, Result<Option<Value>>>;

    fn start(&mut self, request: Request, data: Arc<Data>) -> BoxStream<'static, Response>;
}

struct Parts<'a, S, E, OnInit, OnPing> {
    on_connection_init: &'a mut Option<OnInit>,
    on_ping: &'a mut OnPing,
    executor: &'a mut E,
    stream: Pin<&'a mut S>,
}

impl<S, E, OnInit, InitFut, OnPing, PingFut> Host for Parts<'_, S, E, OnInit, OnPing>
where
    E: Executor,
    S: Stream<Item = json::Result<ClientMessage>>,
    OnInit: FnOnce(Value) -> InitFut,
    InitFut: Future<Output = Result<Data>> + Send + 'static,
    OnPing: FnOnce(Option<&Data>, Option<Value>) -> PingFut + Clone,
    PingFut: Future<Output = Result<Option<Value>>> + Send + 'static,
{
    fn poll_message(&mut self, cx: &mut Context<'_>) -> Poll<Option<json::Result<ClientMessage>>> {
        self.stream.as_mut().poll_next(cx)
    }

    fn init(&mut self, payload: Value) -> Option<BoxFuture<'static, Result<Data>>> {
        let on_connection_init = self.on_connection_init.take()?;
        Some(Box::pin(on_connection_init(payload)))
    }

    fn ping(
        &mut self,
        data: Option<&Data>,
        payload: Option<Value>,
    ) -> BoxFuture<'static, Result<Option<Value>>> {
        Box::pin(self.on_ping.clone()(data, payload))
    }

    fn start(&mut self, request: Request, data: Arc<Data>) -> BoxStream<'static, Response> {
        self.executor.execute_stream(request, Some(data))
    }
}

type MessageMapStream<S> =
    futures_util::stream::Map<S, fn(<S as Stream>::Item) -> json::Result<ClientMessage>>;

/// Default connection initializer type.
pub type DefaultOnConnInitType = fn(Value) -> Ready<Result<Data>>;

/// Default ping handler type.
pub type DefaultOnPingType = fn(Option<&Data>, Option<Value>) -> Ready<Result<Option<Value>>>;

/// Default connection initializer function.
pub fn default_on_connection_init(_: Value) -> Ready<Result<Data>> {
    futures_util::future::ready(Ok(Data::default()))
}

/// Default ping handler function.
pub fn default_on_ping(_: Option<&Data>, _: Option<Value>) -> Ready<Result<Option<Value>>> {
    futures_util::future::ready(Ok(None))
}

impl<S, E> WebSocket<S, E, DefaultOnConnInitType, DefaultOnPingType>
where
    E: Executor,
    S: Stream<Item = json::Result<ClientMessage>>,
{
    /// Create a new websocket from [`ClientMessage`] stream.
    pub fn from_message_stream(executor: E, stream: S, protocol: Protocols) -> Self {
        WebSocket {
            on_connection_init: Some(default_on_connection_init),
            on_ping: default_on_ping,
            executor,
            stream,
            connection: Connection::new(protocol),
        }
    }
}

impl<S, E> WebSocket<MessageMapStream<S>, E, DefaultOnConnInitType, DefaultOnPingType>
where
    E: Executor,
    S: Stream,
    S::Item: AsRef<[u8]>,
{
    /// Create a new websocket from bytes stream.
    pub fn new(executor: E, stream: S, protocol: Protocols) -> Self {
        let stream =
            stream.map(ClientMessage::from_bytes as fn(S::Item) -> json::Result<ClientMessage>);
        WebSocket::from_message_stream(executor, stream, protocol)
    }
}

impl<S, E, OnInit, OnPing> WebSocket<S, E, OnInit, OnPing>
where
    E: Executor,
    S: Stream<Item = json::Result<ClientMessage>>,
{
    /// Specify a connection data.
    ///
    /// This data usually comes from HTTP requests.
    /// When the `GQL_CONNECTION_INIT` message is received, this data will be
    /// merged with the data returned by the closure specified by
    /// `with_initializer` into the final subscription context data.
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
    pub fn on_connection_init<F, R>(self, callback: F) -> WebSocket<S, E, F, OnPing>
    where
        F: FnOnce(Value) -> R + Send + 'static,
        R: Future<Output = Result<Data>> + Send + 'static,
    {
        WebSocket {
            on_connection_init: Some(callback),
            on_ping: self.on_ping,
            executor: self.executor,
            stream: self.stream,
            connection: self.connection,
        }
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
    pub fn on_ping<F, R>(self, callback: F) -> WebSocket<S, E, OnInit, F>
    where
        F: FnOnce(Option<&Data>, Option<Value>) -> R + Send + Clone + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        WebSocket {
            on_connection_init: self.on_connection_init,
            on_ping: callback,
            executor: self.executor,
            stream: self.stream,
            connection: self.connection,
        }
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

impl<S, E, OnInit, InitFut, OnPing, PingFut> Stream for WebSocket<S, E, OnInit, OnPing>
where
    E: Executor,
    S: Stream<Item = json::Result<ClientMessage>>,
    OnInit: FnOnce(Value) -> InitFut + Send + 'static,
    InitFut: Future<Output = Result<Data>> + Send + 'static,
    OnPing: FnOnce(Option<&Data>, Option<Value>) -> PingFut + Clone + Send + 'static,
    PingFut: Future<Output = Result<Option<Value>>> + Send + 'static,
{
    type Item = WsMessage;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        let this = self.project();
        this.connection.poll(
            &mut Parts {
                on_connection_init: this.on_connection_init,
                on_ping: this.on_ping,
                executor: this.executor,
                stream: this.stream,
            },
            cx,
        )
    }
}

impl Connection {
    fn new(protocol: Protocols) -> Self {
        Self {
            init_fut: None,
            ping_fut: None,
            connection_data: None,
            data: None,
            streams: HashMap::default(),
            turn: 0,
            max_operations: DEFAULT_MAX_OPERATIONS,
            protocol,
            keepalive_timer: None,
            init_timer: None,
            keepalive_due: false,
            close: false,
        }
    }

    fn poll(&mut self, host: &mut dyn Host, cx: &mut Context<'_>) -> Poll<Option<WsMessage>> {
        if self.close {
            return Poll::Ready(None);
        }

        if self.keepalive_due {
            self.keepalive_due = false;
            return Poll::Ready(Some(ServerMessage::KeepAlive.into()));
        }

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

            match host.poll_message(cx) {
                Poll::Pending => break,
                Poll::Ready(None) => {
                    self.close = true;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Err(err))) => {
                    let code = match self.protocol {
                        Protocols::SubscriptionsTransportWS => 1002,
                        Protocols::GraphQLWS => 4400,
                    };
                    return Poll::Ready(Some(self.close(code, &err.to_string())));
                }
                Poll::Ready(Some(Ok(message))) => {
                    if let Some(answer) = self.receive(message, host) {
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

        let first = self.turn.min(self.streams.len());
        let places = [(first, usize::MAX), (0, first)];
        for (skipped, taken) in places {
            let streams = self.streams.iter_mut().enumerate();
            for (place, (id, stream)) in streams.skip(skipped).take(taken) {
                let message = match stream.poll_next_unpin(cx) {
                    Poll::Pending => continue,
                    Poll::Ready(Some(response)) if !response.is_request_error() => {
                        self.turn = place + 1;
                        let message = ServerMessage::Next(self.protocol, id, response).into();
                        return Poll::Ready(Some(message));
                    }
                    Poll::Ready(Some(response)) => {
                        ServerMessage::Error(self.protocol, id, &response.errors).into()
                    }
                    Poll::Ready(None) => ServerMessage::Complete(id).into(),
                };
                self.turn = place;
                let id = id.clone();
                self.streams.remove(&id);
                return Poll::Ready(Some(message));
            }
        }

        Poll::Pending
    }

    /// Takes a message of the client. The answer is `None` if there is none, or
    /// if there is one later.
    fn receive(&mut self, message: ClientMessage, host: &mut dyn Host) -> Option<WsMessage> {
        if self.protocol == Protocols::GraphQLWS
            && let Some(keepalive_timer) = &mut self.keepalive_timer
        {
            keepalive_timer.reset();
        }

        match (self.protocol, message) {
            (_, ClientMessage::ConnectionInit { payload }) => {
                self.init_timer = None;
                match host.init(payload.unwrap_or_default()) {
                    Some(init_fut) => self.init_fut = Some(init_fut),
                    None => return Some(self.refuse(4429, "Too many initialisation requests")),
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
                ClientMessage::Start { id, payload } | ClientMessage::Subscribe { id, payload },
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
                if protocol == Protocols::GraphQLWS && self.streams.contains_key(&id) {
                    return Some(self.close(4409, "Subscriber for this id already exists"));
                }
                if self.streams.len() >= self.max_operations && !self.streams.contains_key(&id) {
                    return Some(self.too_many_operations(&id));
                }
                self.streams.insert(id, host.start(payload, data));
            }
            (protocol, ClientMessage::Stop { id } | ClientMessage::Complete { id }) => {
                let stopped = self.streams.remove(&id).is_some();
                if stopped && protocol == Protocols::SubscriptionsTransportWS {
                    return Some(ServerMessage::Complete(&id).into());
                }
            }
            (Protocols::SubscriptionsTransportWS, ClientMessage::ConnectionTerminate) => {
                self.close = true;
            }
            // Pong must be sent in response from the receiving party as soon as possible.
            (_, ClientMessage::Ping { payload }) => {
                self.ping_fut = Some(host.ping(self.data.as_deref(), payload));
            }
            (_, ClientMessage::Pong { .. }) => {}
        }
        None
    }

    fn too_many_operations(&self, id: &str) -> WsMessage {
        let max = self.max_operations;
        let message = format!("The connection has more than `{max}` operations at once");
        let err = ServerError::coded(ErrorCode::TooManyOperations, message, None);
        ServerMessage::Error(self.protocol, id, &[err.with_limit(max, None)]).into()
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
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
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
        /// Additional details about the pong.
        payload: Option<Value>,
    },
}

impl ClientMessage {
    /// Creates a ClientMessage from an array of bytes
    pub fn from_bytes<T>(message: T) -> json::Result<Self>
    where
        T: AsRef<[u8]>,
    {
        Self::parse(message.as_ref())
    }

    /// Reads the message twice, first for its type only. The derived implementation
    /// keeps a copy of all that comes with the type, until it knows the type.
    fn parse(message: &[u8]) -> json::Result<Self> {
        #[derive(Deserialize)]
        struct Typed {
            r#type: Type,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Type {
            ConnectionInit,
            Start,
            Subscribe,
            Stop,
            Complete,
            ConnectionTerminate,
            Ping,
            Pong,
        }

        #[derive(Deserialize)]
        struct Operation {
            id: String,
            payload: Request,
        }

        #[derive(Deserialize)]
        struct End {
            id: String,
        }

        #[derive(Deserialize)]
        struct Details {
            payload: Option<Value>,
        }

        let details = || json::from_slice(message).map(|Details { payload }| payload);
        let end = || json::from_slice(message).map(|End { id }| id);
        Ok(match json::from_slice::<Typed>(message)?.r#type {
            Type::ConnectionInit => Self::ConnectionInit {
                payload: details()?,
            },
            Type::Start => {
                let Operation { id, payload } = json::from_slice(message)?;
                Self::Start { id, payload }
            }
            Type::Subscribe => {
                let Operation { id, payload } = json::from_slice(message)?;
                Self::Subscribe { id, payload }
            }
            Type::Stop => Self::Stop { id: end()? },
            Type::Complete => Self::Complete { id: end()? },
            Type::ConnectionTerminate => Self::ConnectionTerminate,
            Type::Ping => Self::Ping {
                payload: details()?,
            },
            // Nothing reads it.
            Type::Pong => Self::Pong { payload: None },
        })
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
