// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    convert::Infallible,
    future::{self, Future},
    pin::Pin,
    str::FromStr,
    sync::Arc,
    time::Duration,
};

use axum::{
    Error,
    body::{Body, Bytes},
    extract::{
        FromRequestParts, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{self, Request, Response, StatusCode, request::Parts},
    response::IntoResponse,
};
use futures_util::{Sink, Stream, future::BoxFuture, ready};
use graphql_turbo::{
    AnyExecutor, Data, Executor, Result, Value,
    futures_util::task::{Context, Poll},
    http::{
        ALL_WEBSOCKET_PROTOCOLS, DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_MAX_OPERATIONS,
        DEFAULT_MAX_OPERATIONS_SIZE, OriginPolicy, WebSocket as Connection, WebSocketProtocols,
        WsMessage,
    },
    runtime::TokioTimer,
};
use tower_service::Service;
#[cfg(feature = "tracing")]
use tracing::{Instrument, Span};

use crate::extract::{self, RequestData};

/// Most messages of a client fit in here. The buffer of a connection is there as long as
/// the connection, and all of it is written to each time something is read.
const DEFAULT_READ_BUFFER_SIZE: usize = 4 * 1024;

/// A GraphQL protocol extractor.
///
/// It extract GraphQL protocol from `SEC_WEBSOCKET_PROTOCOL` header.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct GraphQLProtocol(WebSocketProtocols);

impl<S> FromRequestParts<S> for GraphQLProtocol
where
    S: Send + Sync,
{
    type Rejection = StatusCode;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        future::ready(protocol(parts))
    }
}

fn protocol(parts: &Parts) -> Result<GraphQLProtocol, StatusCode> {
    parts
        .headers
        .get(http::header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .and_then(|protocols| {
            protocols
                .split(',')
                .find_map(|p| WebSocketProtocols::from_str(p.trim()).ok())
        })
        .map(GraphQLProtocol)
        .ok_or(StatusCode::BAD_REQUEST)
}

/// A GraphQL subscription service.
///
/// A message can have [`max_json_size`](graphql_turbo::http::RequestOptions::max_json_size) bytes, which
/// comes from the layer [`GraphQLOptions`](crate::GraphQLOptions).
///
/// A program compiles less of it than of a handler with [`GraphQLWebSocket`], as
/// nothing in it depends on a type of the program.
pub struct GraphQLSubscription {
    executor: AnyExecutor,
    settings: Arc<Settings>,
}

/// What all connections of a service have.
#[derive(Clone)]
struct Settings {
    request_data: Option<RequestData>,
    on_connection_init: Option<OnInit>,
    on_ping: Option<OnPing>,
    keepalive_timeout: Option<Duration>,
    connection_init_timeout: Option<Duration>,
    max_operations: usize,
    max_operations_size: usize,
    read_buffer_size: usize,
    origin_policy: OriginPolicy,
}

type OnInit = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Data>> + Send + Sync>;

type OnPing = Arc<
    dyn Fn(Option<&Data>, Option<Value>) -> BoxFuture<'static, Result<Option<Value>>> + Send + Sync,
>;

// A derived one is compiled again in every program that serves a schema.
impl Clone for GraphQLSubscription {
    fn clone(&self) -> Self {
        Self {
            executor: self.executor.clone(),
            settings: self.settings.clone(),
        }
    }
}

impl GraphQLSubscription {
    /// Create a GraphQL subscription service.
    pub fn new(executor: impl Executor) -> Self {
        Self::with_executor(executor.into_any())
    }

    fn with_executor(executor: AnyExecutor) -> Self {
        Self {
            executor,
            settings: Arc::new(Settings {
                request_data: None,
                on_connection_init: None,
                on_ping: None,
                keepalive_timeout: None,
                connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
                max_operations: DEFAULT_MAX_OPERATIONS,
                max_operations_size: DEFAULT_MAX_OPERATIONS_SIZE,
                read_buffer_size: DEFAULT_READ_BUFFER_SIZE,
                origin_policy: OriginPolicy::default(),
            }),
        }
    }

    fn settings(&mut self) -> &mut Settings {
        Arc::make_mut(&mut self.settings)
    }

    /// Puts data that comes from the HTTP request into each connection, which a
    /// resolver finds with `Context::data`. It is called before the connection is
    /// accepted.
    ///
    /// The data of [`on_connection_init`](Self::on_connection_init) is added to it, and
    /// takes the place of what has the same type.
    ///
    /// ```
    /// use axum::{Router, http::request::Parts, routing::get_service};
    /// use graphql_turbo::*;
    /// use graphql_turbo_axum::GraphQLSubscription;
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    ///
    /// struct Token(String);
    ///
    /// fn token(parts: &Parts, data: &mut Data) {
    ///     let token = parts.headers.get("authorization");
    ///     if let Some(Ok(token)) = token.map(|value| value.to_str()) {
    ///         data.insert(Token(token.to_owned()));
    ///     }
    /// }
    ///
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let subscriptions = GraphQLSubscription::new(schema).request_data(token);
    /// let app: Router = Router::new().route("/ws", get_service(subscriptions));
    /// ```
    #[must_use]
    pub fn request_data(mut self, set: impl Fn(&Parts, &mut Data) + Send + Sync + 'static) -> Self {
        self.settings().request_data = Some(Arc::new(set));
        self
    }

    /// Specify a callback function to be called when a connection is
    /// initialized.
    ///
    /// You can get something from the payload of [`GQL_CONNECTION_INIT` message](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md#gql_connection_init) to create [`Data`].
    /// The connection is closed if there is an error.
    #[must_use]
    pub fn on_connection_init<F, R>(mut self, callback: F) -> Self
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Data>> + Send + 'static,
    {
        self.settings().on_connection_init =
            Some(Arc::new(move |payload| Box::pin(callback(payload))));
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
        F: Fn(Option<&Data>, Option<Value>) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        self.settings().on_ping = Some(Arc::new(move |data, payload| {
            Box::pin(callback(data, payload))
        }));
        self
    }

    /// Sets how long a client can take to initialise the connection before it is
    /// closed. The default is [`DEFAULT_CONNECTION_INIT_TIMEOUT`], and `None`
    /// waits without an end.
    #[must_use]
    pub fn connection_init_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings().connection_init_timeout = timeout.into();
        self
    }

    /// Sets how many operations a connection has at once. The default is
    /// [`DEFAULT_MAX_OPERATIONS`], and one more is answered with an `error`
    /// message.
    #[must_use]
    pub fn max_operations(mut self, max: usize) -> Self {
        self.settings().max_operations = max;
        self
    }

    /// Sets about how many bytes the requests of the operations of a connection hold
    /// together. The default is [`DEFAULT_MAX_OPERATIONS_SIZE`], and one more is
    /// answered with an `error` message.
    #[must_use]
    pub fn max_operations_size(mut self, max: usize) -> Self {
        self.settings().max_operations_size = max;
        self
    }

    /// Sets how many bytes of a client are read at once. The default is 4 KiB.
    ///
    /// Each connection keeps a buffer of this size as long as it is open. This is no
    /// limit for a message: the buffer grows for a longer one. A larger buffer takes
    /// fewer reads if clients send long messages.
    ///
    /// In a handler of your own, it is `WebSocketUpgrade::read_buffer_size` that sets
    /// this, and the default there is 128 KiB.
    #[must_use]
    pub fn read_buffer_size(mut self, size: usize) -> Self {
        self.settings().read_buffer_size = size;
        self
    }

    /// Sets how a connection that is no longer used is noticed.
    ///
    /// With the `graphql-transport-ws` protocol the connection is closed if no
    /// message of the client comes in this time. With the older `graphql-ws`
    /// protocol the server sends a keep-alive message after it accepted the
    /// connection, and then each time this time has passed.
    #[must_use]
    pub fn keepalive_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.settings().keepalive_timeout = timeout.into();
        self
    }

    /// Sets which web pages may open a connection. The default is
    /// [`OriginPolicy::same_host`]: a page of the host and the port that the request is
    /// for, by its header `Host`. Any other page is refused with `403 Forbidden`
    /// before anything of the connection is done, as a browser sends the cookies of
    /// the user for such a page as well.
    ///
    /// ```
    /// use graphql_turbo::http::OriginPolicy;
    /// use graphql_turbo_axum::GraphQLSubscription;
    /// # use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    /// # let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    ///
    /// let origins = OriginPolicy::listed(["https://example.com"]).unwrap();
    /// let subscriptions = GraphQLSubscription::new(schema).origin_policy(origins);
    /// ```
    #[must_use]
    pub fn origin_policy(mut self, policy: OriginPolicy) -> Self {
        self.settings().origin_policy = policy;
        self
    }
}

impl<B> Service<Request<B>> for GraphQLSubscription {
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        upgrade(req.into_parts().0, self.clone())
    }
}

fn upgrade(
    mut parts: Parts,
    service: GraphQLSubscription,
) -> BoxFuture<'static, Result<Response<Body>, Infallible>> {
    Box::pin(async move {
        let headers = parts.headers.iter();
        let headers = headers.map(|(name, value)| (name.as_str(), value.as_bytes()));
        let authority = parts.uri.authority().map(|authority| authority.as_str());
        let policy = &service.settings.origin_policy;
        if let Err(refused) = policy.check(headers, authority) {
            return Ok((StatusCode::FORBIDDEN, refused.to_string()).into_response());
        }
        let protocol = match protocol(&parts) {
            Ok(protocol) => protocol,
            Err(err) => return Ok(err.into_response()),
        };
        let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(upgrade) => upgrade,
            Err(err) => return Ok(err.into_response()),
        };

        let options = extract::options(&parts.extensions);
        let max_values = options.max_json_values;
        let mut data = Data::default();
        if let Some(set) = &service.settings.request_data {
            set(&parts, &mut data);
        }

        #[cfg(feature = "tracing")]
        let span = Span::current();

        let resp = upgrade
            .protocols(ALL_WEBSOCKET_PROTOCOLS)
            .max_message_size(options.max_json_size)
            .read_buffer_size(service.settings.read_buffer_size)
            .on_upgrade(move |stream| {
                let connection = service.connection(stream, protocol).with_data(data);
                let task = connection.max_json_values(max_values).serve();
                #[cfg(feature = "tracing")]
                let task = task.instrument(span);
                task
            });
        Ok(resp.into_response())
    })
}

impl GraphQLSubscription {
    fn connection(self, stream: WebSocket, protocol: GraphQLProtocol) -> GraphQLWebSocket {
        let settings = &*self.settings;
        let mut socket = GraphQLWebSocket::with_socket(Box::pin(stream), self.executor, protocol);
        socket.keepalive_timeout = settings.keepalive_timeout;
        socket.connection_init_timeout = settings.connection_init_timeout;
        socket.max_operations = settings.max_operations;
        socket = socket.max_operations_size(settings.max_operations_size);
        if let Some(callback) = settings.on_connection_init.clone() {
            socket = socket.on_connection_init(move |payload| callback(payload));
        }
        if let Some(callback) = settings.on_ping.clone() {
            socket = socket.on_ping(move |data, payload| callback(data, payload));
        }
        socket
    }
}

/// A Websocket connection for GraphQL subscription.
///
/// This is for a handler of your own that accepts the connection. Any web page can open
/// one, with the cookies of the user, so such a handler checks where the page is from
/// with [`OriginPolicy::check`] first. A [`GraphQLSubscription`] does that.
pub struct GraphQLWebSocket {
    connection: Connection<Socket>,
    keepalive_timeout: Option<Duration>,
    connection_init_timeout: Option<Duration>,
    max_operations: usize,
}

impl GraphQLWebSocket {
    /// Create a [`GraphQLWebSocket`] object.
    pub fn new<S>(stream: S, executor: impl Executor, protocol: GraphQLProtocol) -> Self
    where
        S: Stream<Item = Result<Message, Error>> + Sink<Message> + Send + 'static,
    {
        Self::with_socket(Box::pin(stream), executor.into_any(), protocol)
    }

    /// Create a [`GraphQLWebSocket`] object with sink and stream objects.
    pub fn new_with_pair(
        sink: impl Sink<Message> + Send + 'static,
        stream: impl Stream<Item = Result<Message, Error>> + Send + 'static,
        executor: impl Executor,
        protocol: GraphQLProtocol,
    ) -> Self {
        let pair = Pair {
            sink: Box::pin(sink),
            stream: Box::pin(stream),
        };
        Self::with_socket(Box::pin(pair), executor.into_any(), protocol)
    }

    fn with_socket(
        socket: Pin<Box<dyn Transport>>,
        executor: AnyExecutor,
        protocol: GraphQLProtocol,
    ) -> Self {
        Self {
            connection: Connection::new(executor, Socket(socket), protocol.0),
            keepalive_timeout: None,
            connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
            max_operations: DEFAULT_MAX_OPERATIONS,
        }
    }

    /// Specify the initial subscription context data, usually you can get
    /// something from the incoming request to create it.
    #[must_use]
    pub fn with_data(self, data: Data) -> Self {
        Self {
            connection: self.connection.connection_data(data),
            ..self
        }
    }

    /// Specify a callback function to be called when the connection is
    /// initialized.
    ///
    /// You can get something from the payload of [`GQL_CONNECTION_INIT` message](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md#gql_connection_init) to create [`Data`].
    /// The data returned by this callback function will be merged with the data
    /// specified by [`with_data`](Self::with_data).
    #[must_use]
    pub fn on_connection_init<F, R>(self, callback: F) -> Self
    where
        F: FnOnce(Value) -> R + Send + 'static,
        R: Future<Output = graphql_turbo::Result<Data>> + Send + 'static,
    {
        Self {
            connection: self.connection.on_connection_init(callback),
            ..self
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
    pub fn on_ping<F, R>(self, callback: F) -> Self
    where
        F: FnOnce(Option<&Data>, Option<Value>) -> R + Clone + Send + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        Self {
            connection: self.connection.on_ping(callback),
            ..self
        }
    }

    /// Sets how long a client can take to initialise the connection before it is
    /// closed. The default is [`DEFAULT_CONNECTION_INIT_TIMEOUT`], and `None`
    /// waits without an end.
    #[must_use]
    pub fn connection_init_timeout(self, timeout: impl Into<Option<Duration>>) -> Self {
        Self {
            connection_init_timeout: timeout.into(),
            ..self
        }
    }

    /// Sets how many operations a connection has at once. The default is
    /// [`DEFAULT_MAX_OPERATIONS`], and one more is answered with an `error`
    /// message.
    #[must_use]
    pub fn max_operations(self, max: usize) -> Self {
        Self {
            max_operations: max,
            ..self
        }
    }

    /// Sets about how many bytes the requests of the operations of a connection hold
    /// together. The default is [`DEFAULT_MAX_OPERATIONS_SIZE`], and one more is
    /// answered with an `error` message.
    #[must_use]
    pub fn max_operations_size(self, max: usize) -> Self {
        Self {
            connection: self.connection.max_operations_size(max),
            ..self
        }
    }

    /// Sets how many values a message of the client has. The default is that of
    /// [`RequestOptions::max_json_values`](graphql_turbo::http::RequestOptions::max_json_values),
    /// and the connection is closed when one has more. A [`GraphQLSubscription`] takes it
    /// from the options of the request.
    #[must_use]
    pub fn max_json_values(self, max: usize) -> Self {
        Self {
            connection: self.connection.max_json_values(max),
            ..self
        }
    }

    /// Sets how a connection that is no longer used is noticed.
    ///
    /// With the `graphql-transport-ws` protocol the connection is closed if no
    /// message of the client comes in this time. With the older `graphql-ws`
    /// protocol the server sends a keep-alive message after it accepted the
    /// connection, and then each time this time has passed.
    #[must_use]
    pub fn keepalive_timeout(self, timeout: impl Into<Option<Duration>>) -> Self {
        Self {
            keepalive_timeout: timeout.into(),
            ..self
        }
    }

    /// Processing subscription requests.
    pub fn serve(self) -> BoxFuture<'static, ()> {
        Box::pin(Forward {
            connection: self
                .connection
                .keepalive_timeout(TokioTimer::default(), self.keepalive_timeout)
                .connection_init_timeout(TokioTimer::default(), self.connection_init_timeout)
                .max_operations(self.max_operations),
            message: None,
            is_sending: false,
        })
    }
}

// An application has its own copy of what is generic over its executor, its
// callbacks or its socket. So a connection is used without their types.

/// What messages come from and go to. An error of the sink only says that it is of
/// no use any more.
trait Transport: Send {
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>>;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>>;

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Closed>;

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>>;
}

struct Closed;

impl<S> Transport for S
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message> + Send,
{
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        loop {
            match ready!(Stream::poll_next(self.as_mut(), cx)) {
                Some(Ok(msg @ (Message::Text(_) | Message::Binary(_)))) => {
                    return Poll::Ready(Some(msg.into_data()));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Poll::Ready(None),
            }
        }
    }

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        Sink::poll_ready(self, cx).map_err(|_| Closed)
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Closed> {
        Sink::start_send(self, message).map_err(|_| Closed)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        Sink::poll_flush(self, cx).map_err(|_| Closed)
    }
}

/// The two halves of a transport.
struct Pair<Sink, Stream> {
    sink: Pin<Box<Sink>>,
    stream: Pin<Box<Stream>>,
}

impl<K, S: Stream> Stream for Pair<K, S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        self.stream.as_mut().poll_next(cx)
    }
}

impl<K: Sink<Message>, S> Sink<Message> for Pair<K, S> {
    type Error = K::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), K::Error>> {
        self.sink.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), K::Error> {
        self.sink.as_mut().start_send(message)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), K::Error>> {
        self.sink.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), K::Error>> {
        self.sink.as_mut().poll_close(cx)
    }
}

/// The messages of the client, and what the ones of the server go to.
struct Socket(Pin<Box<dyn Transport>>);

impl Stream for Socket {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.as_mut().poll_next(cx)
    }
}

/// Sends the messages of the server, each once the one before it is out, until
/// there are no more or the client is gone.
struct Forward {
    connection: Connection<Socket>,
    /// The message that waits for the sink.
    message: Option<Message>,
    /// Whether the last message is not out yet.
    is_sending: bool,
}

impl Forward {
    fn poll_send(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        if !self.is_sending {
            return Poll::Ready(Ok(()));
        }
        let sink = &mut Pin::new(&mut self.connection).stream_mut().get_mut().0;
        if self.message.is_some() {
            ready!(sink.as_mut().poll_ready(cx))?;
            if let Some(message) = self.message.take() {
                sink.as_mut().start_send(message)?;
            }
        }
        ready!(sink.as_mut().poll_flush(cx))?;
        self.is_sending = false;
        Poll::Ready(Ok(()))
    }
}

impl Future for Forward {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            if ready!(self.poll_send(cx)).is_err() {
                return Poll::Ready(());
            }
            match ready!(Pin::new(&mut self.connection).poll_next(cx)) {
                Some(msg) => {
                    self.message = Some(message(msg));
                    self.is_sending = true;
                }
                None => return Poll::Ready(()),
            }
        }
    }
}

fn message(msg: WsMessage) -> Message {
    match msg {
        WsMessage::Text(text) => Message::Text(text.into()),
        WsMessage::Close(code, reason) => Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use std::pin::pin;

    use futures_util::{StreamExt, stream, task::noop_waker};
    use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};

    use super::*;

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    /// Is busy every other time it is asked, and fails after `limit` messages.
    #[derive(Clone)]
    struct SlowSink {
        sent: Arc<Mutex<Vec<String>>>,
        limit: usize,
        is_busy: bool,
        is_flushed: bool,
    }

    impl SlowSink {
        fn poll(&mut self) -> Poll<Result<(), ()>> {
            self.is_busy = !self.is_busy;
            if self.is_busy {
                Poll::Pending
            } else {
                Poll::Ready(Ok(()))
            }
        }
    }

    impl Sink<Message> for SlowSink {
        type Error = ();

        fn poll_ready(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            assert!(self.is_flushed);
            if self.sent.lock().unwrap().len() == self.limit {
                return Poll::Ready(Err(()));
            }
            self.poll()
        }

        fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), ()> {
            self.is_flushed = false;
            let text = message.into_text().unwrap();
            self.sent.lock().unwrap().push(text.to_string());
            Ok(())
        }

        fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            ready!(self.poll())?;
            self.is_flushed = true;
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// What a client gets for a query, and whether the connection ended then.
    fn answers(limit: usize) -> (Vec<String>, bool) {
        let messages = [
            Message::Ping(Bytes::new()),
            Message::Text(r#"{"type":"connection_init"}"#.into()),
            Message::Binary(
                r#"{"type":"subscribe","id":"1","payload":{"query":"{ value }"}}"#.into(),
            ),
        ];
        let sink = SlowSink {
            sent: Arc::default(),
            limit,
            is_busy: false,
            is_flushed: true,
        };
        let sent = sink.sent.clone();
        let mut serve = pin!(
            GraphQLWebSocket::new_with_pair(
                sink,
                stream::iter(messages.map(Ok)).chain(stream::pending()),
                Schema::new(Query, EmptyMutation, EmptySubscription).unwrap(),
                GraphQLProtocol(WebSocketProtocols::GraphQLWS),
            )
            .serve()
        );
        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);
        let ended = (0..100).any(|_| serve.as_mut().poll(&mut cx).is_ready());
        let sent = sent.lock().unwrap().clone();
        (sent, ended)
    }

    #[tokio::test]
    async fn test_waits_for_a_slow_client() {
        let expected = [
            r#"{"type":"connection_ack"}"#,
            r#"{"type":"next","id":"1","payload":{"data":{"value":10}}}"#,
            r#"{"type":"complete","id":"1"}"#,
        ];
        assert_eq!(
            answers(usize::MAX),
            (expected.map(String::from).to_vec(), false)
        );
    }

    #[tokio::test]
    async fn test_ends_when_the_client_is_gone() {
        let (sent, ended) = answers(1);
        assert_eq!(sent, [r#"{"type":"connection_ack"}"#]);
        assert!(ended);
    }
}
