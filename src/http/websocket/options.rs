// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the connections of a server have in common, for all integrations.

use std::{fmt, future::Future, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;

use super::{
    DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_MAX_OPERATIONS_SIZE,
    Protocols, UnknownWebSocketProtocol,
};
use crate::{
    Data, Result, Value,
    http::{
        HttpResponse, OriginPolicy, OriginRefused, RequestHead, RequestHeaders, ResponseBody,
        Shutdown, StatusCode,
        shutdown::{Member, SHUTTING_DOWN},
    },
};

/// How many bytes one frame of a client has at most if nothing else is set: 1 MiB.
pub const DEFAULT_MAX_FRAME_SIZE: usize = 1024 * 1024;

/// How long a client can take nothing of a message if nothing else is set.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Most messages of a client fit in here.
const DEFAULT_READ_BUFFER_SIZE: usize = 4 * 1024;

type OnInit = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Data>> + Send + Sync>;
type OnPing = Arc<
    dyn Fn(Option<&Data>, Option<Value>) -> BoxFuture<'static, Result<Option<Value>>> + Send + Sync,
>;

/// The settings of the WebSocket connections of a server. They are the same for each
/// integration, and a copy of them is cheap.
///
/// How long a message is and how many values it has comes from the
/// [`RequestOptions`](crate::http::RequestOptions), as for a request over HTTP.
///
/// ```
/// use std::time::Duration;
///
/// use graphql_turbo::http::{OriginPolicy, WebSocketOptions};
///
/// let options = WebSocketOptions::default()
///     .origin_policy(OriginPolicy::listed(["https://example.com"])?)
///     .keepalive_interval(Duration::from_secs(15))
///     .max_operations(50);
/// # Ok::<_, graphql_turbo::http::InvalidOrigin>(())
/// ```
#[derive(Clone)]
pub struct WebSocketOptions(Arc<Settings>);

#[derive(Clone)]
pub(super) struct Settings {
    pub(super) on_connection_init: Option<OnInit>,
    pub(super) on_ping: Option<OnPing>,
    pub(super) keepalive_interval: Option<Duration>,
    pub(super) connection_init_timeout: Option<Duration>,
    pub(super) write_timeout: Option<Duration>,
    pub(super) max_operations: Option<usize>,
    pub(super) max_operations_size: usize,
    max_frame_size: usize,
    read_buffer_size: usize,
    origin_policy: OriginPolicy,
    shutdown: Option<Shutdown>,
}

impl Default for WebSocketOptions {
    fn default() -> Self {
        Self(Arc::new(Settings {
            on_connection_init: None,
            on_ping: None,
            keepalive_interval: Some(DEFAULT_KEEPALIVE_INTERVAL),
            connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
            write_timeout: Some(DEFAULT_WRITE_TIMEOUT),
            max_operations: None,
            max_operations_size: DEFAULT_MAX_OPERATIONS_SIZE,
            max_frame_size: DEFAULT_MAX_FRAME_SIZE,
            read_buffer_size: DEFAULT_READ_BUFFER_SIZE,
            origin_policy: OriginPolicy::default(),
            shutdown: None,
        }))
    }
}

impl fmt::Debug for WebSocketOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocketOptions").finish_non_exhaustive()
    }
}

impl WebSocketOptions {
    pub(super) fn settings(&self) -> &Settings {
        &self.0
    }

    // Not generic, or a program compiles the copy of the settings for each callback.
    fn settings_mut(&mut self) -> &mut Settings {
        Arc::make_mut(&mut self.0)
    }

    /// Specify a callback function to be called when a connection is
    /// initialized.
    ///
    /// You can get something from the payload of [`GQL_CONNECTION_INIT` message](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md#gql_connection_init) to create [`Data`].
    /// It is added to what the connection has from the HTTP request, and takes the place
    /// of what has the same type. The connection is closed if there is an error.
    #[must_use]
    pub fn on_connection_init<F, R>(mut self, callback: F) -> Self
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Data>> + Send + 'static,
    {
        let callback: OnInit = Arc::new(move |payload| Box::pin(callback(payload)));
        self.settings_mut().on_connection_init = Some(callback);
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
        F: Fn(Option<&Data>, Option<Value>) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        let callback: OnPing = Arc::new(move |data, payload| Box::pin(callback(data, payload)));
        self.settings_mut().on_ping = Some(callback);
        self
    }

    /// Sets how long a client can take to initialise the connection before it is
    /// closed. The default is [`DEFAULT_CONNECTION_INIT_TIMEOUT`], and `None`
    /// waits without an end.
    #[must_use]
    pub fn connection_init_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        let timeout = timeout.into();
        self.settings_mut().connection_init_timeout = timeout;
        self
    }

    /// Sets how often the client is asked whether it is still there. The default is
    /// [`DEFAULT_KEEPALIVE_INTERVAL`], and `None` never asks.
    ///
    /// The connection is closed with the code 3008 if nothing at all came from the client
    /// until the next time. With the `graphql-transport-ws` protocol the server sends a `ping`
    /// message, and any message of the client is an answer. With the older `graphql-ws`
    /// protocol it sends a `ka` message when the connection is accepted, and then twice in each
    /// interval: its clients take a connection for a dead one without them, some of them after
    /// 30 seconds. No client answers to it, so a ping frame is sent as well.
    ///
    /// A proxy in front of the server closes a connection on which nothing
    /// was sent for some time, and that time has to be longer than this one.
    #[must_use]
    pub fn keepalive_interval(mut self, interval: impl Into<Option<Duration>>) -> Self {
        let interval = interval.into();
        self.settings_mut().keepalive_interval = interval;
        self
    }

    /// Sets how long a client can take nothing of what is sent to it. The default is
    /// [`DEFAULT_WRITE_TIMEOUT`], and `None` waits without an end.
    ///
    /// The connection ends then, with all of its operations. No close frame can pass the
    /// message that waits, so the client sees an end without a code. A client that takes
    /// some of a message stays, however long the whole of it takes. When such a one stops,
    /// it is noticed after at most twice this time.
    #[must_use]
    pub fn write_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        let timeout = timeout.into();
        self.settings_mut().write_timeout = timeout;
        self
    }

    /// Sets how many operations a connection has at once. The default is
    /// [`DEFAULT_MAX_OPERATIONS`](crate::http::DEFAULT_MAX_OPERATIONS). One more is
    /// answered with an `error` message, which has the code
    /// [`ErrorCode::TooManyOperations`](crate::ErrorCode::TooManyOperations). The connection
    /// and its other operations stay.
    ///
    /// A connection with [`LimitMode::SafeMax`](crate::LimitMode::SafeMax) has the larger
    /// of this and 10,000. The mode is that in the data of the connection, or else that of
    /// the schema.
    #[must_use]
    pub fn max_operations(mut self, max: usize) -> Self {
        self.settings_mut().max_operations = Some(max);
        self
    }

    /// Sets about how many bytes the requests of the operations of a connection hold
    /// together. The default is [`DEFAULT_MAX_OPERATIONS_SIZE`].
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
        self.settings_mut().max_operations_size = max;
        self
    }

    /// Sets how many bytes one frame of a client has at most. The default is
    /// [`DEFAULT_MAX_FRAME_SIZE`], 1 MiB, and the connection ends when one is larger.
    ///
    /// A message that is sent as one frame has this limit. One of several frames can have
    /// [`max_json_size`](crate::http::RequestOptions::max_json_size) bytes, which is
    /// 16 MiB. For longer messages of clients that send each as one frame, raise this.
    ///
    /// A frame says at its start how long it is, and a server makes place for all of it
    /// then, before any of it is there. So this is also how much place a client can take
    /// without sending anything.
    #[must_use]
    pub fn max_frame_size(mut self, max: usize) -> Self {
        self.settings_mut().max_frame_size = max;
        self
    }

    /// Sets how many bytes of a client are read at once, where the server lets this be
    /// set, as axum does. The default is 4 KiB.
    ///
    /// Each connection keeps a buffer of this size as long as it is open. This is no
    /// limit for a message: the buffer grows for a longer one. A larger buffer takes
    /// fewer reads if clients send long messages.
    #[must_use]
    pub fn read_buffer_size(mut self, size: usize) -> Self {
        self.settings_mut().read_buffer_size = size;
        self
    }

    /// Sets which web pages may open a connection. The default is
    /// [`OriginPolicy::same_host`]: a page of the host and the port that the request is
    /// for, by its header `Host`. Any other page is refused with `403 Forbidden`
    /// before anything of the connection is done, as a browser sends the cookies of
    /// the user for such a page as well.
    #[must_use]
    pub fn origin_policy(mut self, policy: OriginPolicy) -> Self {
        self.settings_mut().origin_policy = policy;
        self
    }

    /// Lets the server close its connections when it stops, with
    /// [`Shutdown::close`]. Without this they end when their tasks do, and the
    /// client gets no close frame.
    #[must_use]
    pub fn shutdown(mut self, shutdown: &Shutdown) -> Self {
        self.settings_mut().shutdown = Some(shutdown.clone());
        self
    }

    /// Decides from an HTTP request whether it may open a connection, and which protocol
    /// it has then. An integration calls this before anything else is done for it.
    ///
    /// The connection is one of the [`shutdown`](Self::shutdown) from now on. Its
    /// [`Shutdown::close`] waits until what this returns is dropped, or until the
    /// [`WebSocketConnection`](crate::http::WebSocketConnection) made of it has ended.
    ///
    /// # Errors
    ///
    /// If the page is not one of the [`origin_policy`](Self::origin_policy), if the client
    /// knows neither protocol, or if the server stops.
    pub fn accept(
        &self,
        head: &RequestHead<'_, impl RequestHeaders>,
    ) -> Result<AcceptedWebSocket, WebSocketRefusal> {
        self.0
            .origin_policy
            .check(head.headers.iter(), head.authority)
            .map_err(WebSocketRefusal::Origin)?;
        let member = match &self.0.shutdown {
            Some(shutdown) => Some(shutdown.accept().ok_or(WebSocketRefusal::ShuttingDown)?),
            None => None,
        };
        let protocol = Protocols::negotiate(&head.headers).ok_or(WebSocketRefusal::Protocol)?;
        Ok(AcceptedWebSocket {
            protocol,
            options: self.clone(),
            member,
        })
    }
}

/// A connection that [`WebSocketOptions::accept`] lets in. It has all that was decided for
/// it, and is what a [`WebSocketConnection`](crate::http::WebSocketConnection) is made of.
#[must_use = "the connection is only there once it is served"]
pub struct AcceptedWebSocket {
    pub(super) protocol: Protocols,
    pub(super) options: WebSocketOptions,
    pub(super) member: Option<Member>,
}

impl AcceptedWebSocket {
    /// The protocol, which the header `Sec-WebSocket-Protocol` of the response has to name.
    #[must_use]
    pub fn protocol(&self) -> Protocols {
        self.protocol
    }

    /// How many bytes one frame of the client may have, for an integration to tell the
    /// server.
    #[must_use]
    pub fn max_frame_size(&self) -> usize {
        self.options.0.max_frame_size
    }

    /// How many bytes of the client to read at once, for an integration to tell the server.
    #[must_use]
    pub fn read_buffer_size(&self) -> usize {
        self.options.0.read_buffer_size
    }
}

impl fmt::Debug for AcceptedWebSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcceptedWebSocket")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

/// Why a request for a connection is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebSocketRefusal {
    /// The page that asks may not open one.
    Origin(OriginRefused),
    /// The header `Sec-WebSocket-Protocol` has none of
    /// [`ALL_WEBSOCKET_PROTOCOLS`](crate::http::ALL_WEBSOCKET_PROTOCOLS).
    Protocol,
    /// The server stops, by [`Shutdown::close`].
    ShuttingDown,
}

impl WebSocketRefusal {
    /// The status to answer with.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        match self {
            Self::Origin(_) => StatusCode::FORBIDDEN,
            Self::Protocol => StatusCode::BAD_REQUEST,
            Self::ShuttingDown => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// The response to the request, whose body says why.
    #[must_use]
    pub fn to_response(&self) -> HttpResponse<ResponseBody> {
        let mut response = HttpResponse::new(ResponseBody::Full(self.to_string().into_bytes()));
        *response.status_mut() = self.status();
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        response
    }
}

impl fmt::Display for WebSocketRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Origin(refused) => refused.fmt(f),
            Self::Protocol => UnknownWebSocketProtocol.fmt(f),
            Self::ShuttingDown => f.write_str(SHUTTING_DOWN),
        }
    }
}

impl std::error::Error for WebSocketRefusal {}
