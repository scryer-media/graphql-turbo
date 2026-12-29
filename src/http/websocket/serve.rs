// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Serves a connection on the socket of any web server.

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};

use bytes::Bytes;
use futures_util::task::AtomicWaker;

use super::{
    Connection, DEFAULT_WRITE_TIMEOUT, Protocols, Received, WebSocketOptions, WebSocketShutdown,
    WsMessage, read,
    shutdown::{Member, Phase},
};
use crate::{
    Data, Executor, Result, Value,
    http::{
        DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL, RequestOptions,
        interval::Interval,
    },
    runtime::Timer,
};

/// What a [`WsTransport`] has from the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsFrame {
    /// A whole message, of text or of bytes.
    Message(Bytes),

    /// A part of a message that comes in several frames, for a server that does not put
    /// them together itself.
    Part {
        /// What the frame has.
        bytes: Bytes,
        /// Whether the message ends with it.
        is_last: bool,
    },

    /// A ping frame that the server does not answer itself. The connection does, with
    /// [`WsMessage::Pong`].
    Ping(Bytes),

    /// Another sign that the client is there, like a pong frame. It is also what a server
    /// says of a ping or a close frame that it answers itself.
    Alive,

    /// A frame or a message that has more bytes than the server takes. The connection is
    /// closed with the code 1009.
    TooLarge,

    /// The client closes the connection, and the server did not answer that itself.
    Close,
}

/// The error of a [`WsTransport`] that takes no more messages, as the client is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WsClosed;

/// The socket of a web server, which a [`WebSocketConnection`] is served on.
///
/// This is all that an integration of another server has to do for WebSockets, beside
/// the upgrade. It only converts frames:
///
/// 1. Call [`WebSocketOptions::accept`] with the head of the HTTP request, and answer with
///    [`WebSocketRefusal::to_response`](crate::http::WebSocketRefusal::to_response) if it
///    refuses.
/// 2. Let the server accept the socket, with the protocol that `accept` returned, and tell
///    it the [`frame_limit`](WebSocketOptions::frame_limit).
/// 3. Make a [`WebSocketConnection`], and run what its
///    [`serve`](WebSocketConnection::serve) returns in a task of the server.
///
/// The connection does the rest: the messages of both protocols, their limits, all timers
/// and the codes that it is closed with. It reads the next frame when it has use for it,
/// and sends a message when the one before it is out. So neither side needs a queue.
///
/// A server that answers a ping itself says [`WsFrame::Alive`] for it, each time. The
/// connection sends that answer with [`poll_flush`](Self::poll_flush) before it reads the
/// next frame, so at most one of them waits, and it has the same timeout as a message. Of a
/// ping that the server does not tell of, the connection can bound nothing.
///
/// A method that has to wait wakes the task once it can go on. For the ones that send, that
/// is what [`write_timeout`](WebSocketOptions::write_timeout) goes by: a client that takes
/// some of a message wakes the task now and then, and one that takes nothing never does. So
/// a server that only says when a whole message is out gets a long one in several frames.
///
/// For requests over HTTP see [`IncomingRequest`](crate::http::IncomingRequest).
///
/// A socket that keeps what is sent, and has what the client says from the start:
///
/// ```
/// use std::{collections::VecDeque, sync::{Arc, Mutex}, task::{Context, Poll}};
///
/// use graphql_turbo::{
///     EmptyMutation, EmptySubscription, Object, Schema,
///     http::{
///         WebSocketConnection, WebSocketProtocols, WsClosed, WsFrame, WsMessage, WsTransport,
///     },
///     runtime::TokioTimer,
/// };
///
/// struct Socket {
///     received: VecDeque<WsFrame>,
///     sent: Arc<Mutex<Vec<WsMessage>>>,
/// }
///
/// impl WsTransport for Socket {
///     fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Option<WsFrame>> {
///         Poll::Ready(self.received.pop_front())
///     }
///
///     fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
///         Poll::Ready(Ok(()))
///     }
///
///     fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
///         self.sent.lock().unwrap().push(message);
///         Ok(())
///     }
///
///     fn poll_flush(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
///         Poll::Ready(Ok(()))
///     }
/// }
///
/// # struct Query;
/// # #[Object]
/// # impl Query {
/// #     async fn value(&self) -> i32 { 1 }
/// # }
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let sent = Arc::default();
/// let init = r#"{"type":"connection_init"}"#;
/// let socket = Socket {
///     received: [WsFrame::Message(init.into())].into(),
///     sent: Arc::clone(&sent),
/// };
/// WebSocketConnection::new(schema, WebSocketProtocols::GraphQLWS)
///     .serve(socket, TokioTimer::default())
///     .await;
/// let ack = r#"{"type":"connection_ack"}"#;
/// assert_eq!(*sent.lock().unwrap(), [WsMessage::Text(ack.into())]);
/// # });
/// ```
pub trait WsTransport {
    /// The next frame of the client, or `None` once it is gone, however that came about.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>>;

    /// Whether there is place for one message.
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>>;

    /// Takes a message, after [`poll_ready`](Self::poll_ready) said that there is place.
    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed>;

    /// Sends what was taken, and what the server answers itself.
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>>;
}

impl<T: WsTransport + ?Sized> WsTransport for Box<T> {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        (**self).poll_next(cx)
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        (**self).poll_ready(cx)
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        (**self).start_send(message)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        (**self).poll_flush(cx)
    }
}

/// A GraphQL connection that is served on the socket of a web server, a [`WsTransport`].
///
/// It has the defaults of the [`WebSocketOptions`] and of the [`RequestOptions`] unless
/// others are given.
pub struct WebSocketConnection {
    connection: Connection,
    keepalive_interval: Option<Duration>,
    connection_init_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
    /// The parts of a message whose last one is not there.
    parts: Vec<u8>,
    max_message_size: usize,
    outgoing: Outgoing,
    shutdown: Option<WebSocketShutdown>,
    /// There once it is served, if it has a shutdown.
    member: Option<Member>,
}

/// The message that is being sent.
#[derive(Default)]
struct Outgoing {
    /// The message that waits for the transport.
    message: Option<WsMessage>,
    /// Whether the last message is not out yet, or an answer of the server itself.
    is_sending: bool,
    /// Whether it had to wait, which says that the client took something once it is out.
    has_waited: bool,
    /// Runs while the message has to wait.
    timeout: Option<Interval>,
    /// Kept once a message had to wait.
    blocked: Option<Blocked>,
}

/// Notices whether a client takes something of a message that waits. Only the methods of
/// the transport that send have this waker, so nothing else that wakes the task counts.
struct Blocked {
    progress: Arc<Progress>,
    waker: Waker,
}

#[derive(Default)]
struct Progress {
    was_made: AtomicBool,
    task: AtomicWaker,
}

impl Wake for Progress {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.was_made.store(true, Ordering::Release);
        self.task.wake();
    }
}

impl Blocked {
    fn new() -> Self {
        let progress = Arc::new(Progress::default());
        Self {
            waker: Waker::from(progress.clone()),
            progress,
        }
    }
}

impl WebSocketConnection {
    /// Creates a connection with the protocol that [`WebSocketOptions::accept`] returned.
    pub fn new(executor: impl Executor, protocol: Protocols) -> Self {
        let mut connection = Connection::new(executor.into_any(), protocol);
        connection.has_frames = true;
        Self {
            connection,
            keepalive_interval: Some(DEFAULT_KEEPALIVE_INTERVAL),
            connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
            write_timeout: Some(DEFAULT_WRITE_TIMEOUT),
            parts: Vec::new(),
            max_message_size: RequestOptions::default().max_json_size,
            outgoing: Outgoing::default(),
            shutdown: None,
            member: None,
        }
    }

    /// Sets the options. A callback among them takes the place of one that was set
    /// before.
    #[must_use]
    pub fn options(mut self, options: &WebSocketOptions) -> Self {
        let settings = options.settings();
        self.keepalive_interval = settings.keepalive_interval;
        self.connection_init_timeout = settings.connection_init_timeout;
        self.write_timeout = settings.write_timeout;
        self.shutdown.clone_from(&settings.shutdown);
        self.connection.max_operations = settings.max_operations;
        self.connection.max_operations_size = settings.max_operations_size;
        if let Some(callback) = settings.on_connection_init.clone() {
            self.connection.on_connection_init = Some(Box::new(move |payload| callback(payload)));
        }
        if let Some(callback) = settings.on_ping.clone() {
            self.connection.on_ping = Some(Box::new(move |data, payload| callback(data, payload)));
        }
        self
    }

    /// Sets how many bytes and how many values a message of the client has, which are
    /// [`max_json_size`](RequestOptions::max_json_size) and
    /// [`max_json_values`](RequestOptions::max_json_values). The connection is closed with
    /// the code 1009 when one has more.
    #[must_use]
    pub fn request_options(mut self, options: &RequestOptions) -> Self {
        self.max_message_size = options.max_json_size;
        self.connection.max_json_values = options.max_json_values;
        self
    }

    /// Sets the data that all operations of the connection have, which usually comes from
    /// the HTTP request. What `on_connection_init` returns is added to it.
    #[must_use]
    pub fn connection_data(mut self, data: Data) -> Self {
        self.connection.connection_data = Some(data);
        self
    }

    /// Like [`WebSocketOptions::on_connection_init`], with a callback for this connection
    /// alone.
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

    /// Like [`WebSocketOptions::on_ping`], with a callback for this connection alone.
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

    /// Serves the connection until it is closed or the client is gone. Its timers start
    /// now.
    ///
    /// All of the connection is in this future, and nothing else runs for it. Dropping it
    /// at any time ends the operations, and loses at most what the client did not get yet.
    pub fn serve<T: WsTransport + Unpin>(
        mut self,
        transport: T,
        timer: impl Timer,
    ) -> ServeWebSocket<T> {
        self.start(Arc::new(timer));
        ServeWebSocket {
            connection: self,
            transport,
        }
    }

    fn start(&mut self, timer: Arc<dyn Timer>) {
        self.connection.init_timer = self
            .connection_init_timeout
            .map(|timeout| timer.delay(timeout));
        self.outgoing.timeout = self
            .write_timeout
            .map(|timeout| Interval::new(timer.clone(), timeout));
        self.member = (self.shutdown.as_ref()).map(|shutdown| shutdown.join(timer.clone()));
        self.connection
            .keep_alive_each(timer, self.keepalive_interval);
    }

    /// The only loop there is for a transport. It is compiled once, in this crate.
    fn poll(&mut self, transport: &mut dyn WsTransport, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(member) = &mut self.member {
            match member.poll(cx) {
                Phase::Open => {}
                Phase::Closing => self.connection.is_closing = true,
                Phase::Over => {
                    self.end(transport, cx);
                    return Poll::Ready(());
                }
            }
        }
        let Self {
            connection,
            parts,
            max_message_size,
            outgoing,
            ..
        } = self;
        let max_values = connection.max_json_values;
        loop {
            match ready!(outgoing.poll(transport, cx)) {
                Ok(Sent::AtOnce) => {}
                // A client that takes something is there. What it said meanwhile is not
                // read yet.
                Ok(Sent::AfterAWait) => connection.silent = 0,
                Err(WsClosed) => return Poll::Ready(()),
            }
            let next = connection.poll(
                &mut |cx| {
                    // The server may have answered the last frame itself. No more is read
                    // until that is out, or the client could have it pile up.
                    if let Err(WsClosed) = ready!(outgoing.poll(transport, cx)) {
                        return Poll::Ready(None);
                    }
                    let frame = ready!(transport.poll_next(cx));
                    outgoing.is_sending = matches!(frame, Some(WsFrame::Alive));
                    Poll::Ready(
                        frame.map(|frame| receive(frame, parts, *max_message_size, max_values)),
                    )
                },
                cx,
            );
            match ready!(next) {
                Some(message) => {
                    outgoing.message = Some(message);
                    outgoing.is_sending = true;
                }
                None => return Poll::Ready(()),
            }
        }
    }
}

impl WebSocketConnection {
    /// Closes the connection with what the socket takes now, and waits for nothing.
    fn end(&mut self, transport: &mut dyn WsTransport, cx: &mut Context<'_>) {
        let sent = self.outgoing.poll(transport, cx);
        if matches!(sent, Poll::Ready(Ok(_))) && !self.connection.close {
            self.outgoing.message = Some(self.connection.go_away());
            self.outgoing.is_sending = true;
            // Nobody is there to tell that this could not be sent.
            let _ = self.outgoing.poll(transport, cx);
        }
    }
}

/// How the last message went out.
enum Sent {
    AtOnce,
    AfterAWait,
}

impl Outgoing {
    /// Sends the last message if it is not out yet. What was done of that stays done when
    /// this has to wait. It is an error if the client is gone, or took nothing for too long.
    fn poll(
        &mut self,
        transport: &mut dyn WsTransport,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Sent, WsClosed>> {
        if !self.is_sending {
            return Poll::Ready(Ok(Sent::AtOnce));
        }
        let has_waited = std::mem::replace(&mut self.has_waited, true);
        if !has_waited || self.timeout.is_none() {
            // Nearly every message goes out at once, so there is no more to do for one.
            let sent = self.send(transport, cx);
            if sent.is_ready() || self.timeout.is_none() {
                return sent.map_ok(|()| match has_waited {
                    true => Sent::AfterAWait,
                    false => Sent::AtOnce,
                });
            }
        }

        let blocked = self.blocked.get_or_insert_with(Blocked::new);
        let progress = blocked.progress.clone();
        let waker = blocked.waker.clone();
        progress.task.register(cx.waker());
        if !has_waited {
            progress.was_made.store(false, Ordering::Release);
        }
        let sent = self.send(transport, &mut Context::from_waker(&waker));
        let Some(timeout) = &mut self.timeout else {
            return sent.map_ok(|()| Sent::AfterAWait);
        };
        if sent.is_ready() {
            timeout.stop();
            return sent.map_ok(|()| Sent::AfterAWait);
        }
        while timeout.poll(cx).is_ready() {
            if !progress.was_made.swap(false, Ordering::AcqRel) {
                return Poll::Ready(Err(WsClosed));
            }
        }
        Poll::Pending
    }

    /// Hands the message over if that was not done yet, and sends it.
    fn send(
        &mut self,
        transport: &mut dyn WsTransport,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), WsClosed>> {
        if self.message.is_some() {
            ready!(transport.poll_ready(cx))?;
            if let Some(message) = self.message.take() {
                transport.start_send(message)?;
            }
        }
        ready!(transport.poll_flush(cx))?;
        self.is_sending = false;
        self.has_waited = false;
        Poll::Ready(Ok(()))
    }
}

/// What a frame is for the connection. The limits are those of a message.
fn receive(frame: WsFrame, parts: &mut Vec<u8>, max_size: usize, max_values: usize) -> Received {
    match frame {
        WsFrame::Message(message) if message.len() > max_size => Received::TooLarge,
        WsFrame::Message(message) => read(&message, max_values),
        WsFrame::Part { bytes, .. } if bytes.len() > max_size.saturating_sub(parts.len()) => {
            Received::TooLarge
        }
        WsFrame::Part { bytes, is_last } => {
            parts.extend_from_slice(&bytes);
            if is_last {
                read(&std::mem::take(parts), max_values)
            } else {
                Received::Alive
            }
        }
        WsFrame::Ping(payload) => Received::Ping(payload),
        WsFrame::Alive => Received::Alive,
        WsFrame::TooLarge => Received::TooLarge,
        WsFrame::Close => Received::Close,
    }
}

/// Serves a [`WebSocketConnection`]. See [`WebSocketConnection::serve`].
#[must_use = "a connection is only served while this is polled"]
pub struct ServeWebSocket<T> {
    connection: WebSocketConnection,
    transport: T,
}

impl<T: WsTransport + Unpin> Future for ServeWebSocket<T> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = &mut *self;
        this.connection.poll(&mut this.transport, cx)
    }
}
