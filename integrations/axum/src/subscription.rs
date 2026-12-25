use std::{
    convert::Infallible,
    future::Future,
    pin::{Pin, pin},
    str::FromStr,
    time::Duration,
};

use axum::{
    Error,
    body::{Body, Bytes, HttpBody},
    extract::{
        FromRequestParts, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{self, Request, Response, StatusCode, request::Parts},
    response::IntoResponse,
};
use futures_util::{
    FutureExt, Sink, Stream, StreamExt,
    future::BoxFuture,
    ready,
    stream::{SplitSink, SplitStream},
};
use graphql_turbo::{
    Data, Executor, Result, Value,
    futures_util::task::{Context, Poll},
    http::{
        ALL_WEBSOCKET_PROTOCOLS, DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_MAX_OPERATIONS,
        DefaultOnConnInitType, DefaultOnPingType, RequestOptions, WebSocketProtocols, WsMessage,
        default_on_connection_init, default_on_ping,
    },
    runtime::TokioTimer,
};
use tower_service::Service;
#[cfg(feature = "tracing")]
use tracing::{Instrument, Span};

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

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .headers
            .get(http::header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            .and_then(|protocols| {
                protocols
                    .split(',')
                    .find_map(|p| WebSocketProtocols::from_str(p.trim()).ok())
            })
            .map(Self)
            .ok_or(StatusCode::BAD_REQUEST)
    }
}

/// A GraphQL subscription service.
///
/// A message can have [`max_json_size`](RequestOptions::max_json_size) bytes, which
/// comes from the layer [`GraphQLOptions`](crate::GraphQLOptions).
pub struct GraphQLSubscription<E> {
    executor: E,
}

impl<E> Clone for GraphQLSubscription<E>
where
    E: Executor,
{
    fn clone(&self) -> Self {
        Self {
            executor: self.executor.clone(),
        }
    }
}

impl<E> GraphQLSubscription<E>
where
    E: Executor,
{
    /// Create a GraphQL subscription service.
    pub fn new(executor: E) -> Self {
        Self { executor }
    }
}

impl<B, E> Service<Request<B>> for GraphQLSubscription<E>
where
    B: HttpBody + Send + 'static,
    E: Executor,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let executor = self.executor.clone();
        let serve = move |stream, protocol| {
            GraphQLWebSocket::new(stream, executor, protocol)
                .serve()
                .boxed()
        };
        upgrade(req.into_parts().0, Box::new(serve))
    }
}

type Serve = Box<dyn FnOnce(WebSocket, GraphQLProtocol) -> BoxFuture<'static, ()> + Send>;

fn upgrade(
    mut parts: Parts,
    serve: Serve,
) -> BoxFuture<'static, Result<Response<Body>, Infallible>> {
    Box::pin(async move {
        let protocol = match GraphQLProtocol::from_request_parts(&mut parts, &()).await {
            Ok(protocol) => protocol,
            Err(err) => return Ok(err.into_response()),
        };
        let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(upgrade) => upgrade,
            Err(err) => return Ok(err.into_response()),
        };

        let options = parts.extensions.get::<RequestOptions>();
        let max_size = options
            .map_or_else(RequestOptions::default, Clone::clone)
            .max_json_size;

        #[cfg(feature = "tracing")]
        let span = Span::current();

        let resp = upgrade
            .protocols(ALL_WEBSOCKET_PROTOCOLS)
            .max_message_size(max_size)
            .on_upgrade(move |stream| {
                let task = serve(stream, protocol);
                #[cfg(feature = "tracing")]
                let task = task.instrument(span);
                task
            });
        Ok(resp.into_response())
    })
}

/// A Websocket connection for GraphQL subscription.
pub struct GraphQLWebSocket<Sink, Stream, E, OnConnInit, OnPing> {
    sink: Sink,
    stream: Stream,
    executor: E,
    data: Data,
    on_connection_init: OnConnInit,
    on_ping: OnPing,
    protocol: GraphQLProtocol,
    keepalive_timeout: Option<Duration>,
    connection_init_timeout: Option<Duration>,
    max_operations: usize,
}

impl<S, E>
    GraphQLWebSocket<
        SplitSink<S, Message>,
        SplitStream<S>,
        E,
        DefaultOnConnInitType,
        DefaultOnPingType,
    >
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message>,
    E: Executor,
{
    /// Create a [`GraphQLWebSocket`] object.
    pub fn new(stream: S, executor: E, protocol: GraphQLProtocol) -> Self {
        let (sink, stream) = stream.split();
        GraphQLWebSocket::new_with_pair(sink, stream, executor, protocol)
    }
}

impl<Sink, Stream, E> GraphQLWebSocket<Sink, Stream, E, DefaultOnConnInitType, DefaultOnPingType>
where
    Sink: futures_util::sink::Sink<Message>,
    Stream: futures_util::stream::Stream<Item = Result<Message, Error>>,
    E: Executor,
{
    /// Create a [`GraphQLWebSocket`] object with sink and stream objects.
    pub fn new_with_pair(
        sink: Sink,
        stream: Stream,
        executor: E,
        protocol: GraphQLProtocol,
    ) -> Self {
        GraphQLWebSocket {
            sink,
            stream,
            executor,
            data: Data::default(),
            on_connection_init: default_on_connection_init,
            on_ping: default_on_ping,
            protocol,
            keepalive_timeout: None,
            connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
            max_operations: DEFAULT_MAX_OPERATIONS,
        }
    }
}

impl<Sink, Stream, E, OnConnInit, OnConnInitFut, OnPing, OnPingFut>
    GraphQLWebSocket<Sink, Stream, E, OnConnInit, OnPing>
where
    Sink: futures_util::sink::Sink<Message>,
    Stream: futures_util::stream::Stream<Item = Result<Message, Error>>,
    E: Executor,
    OnConnInit: FnOnce(Value) -> OnConnInitFut + Send + 'static,
    OnConnInitFut: Future<Output = graphql_turbo::Result<Data>> + Send + 'static,
    OnPing: FnOnce(Option<&Data>, Option<Value>) -> OnPingFut + Clone + Send + 'static,
    OnPingFut: Future<Output = graphql_turbo::Result<Option<Value>>> + Send + 'static,
{
    /// Specify the initial subscription context data, usually you can get
    /// something from the incoming request to create it.
    #[must_use]
    pub fn with_data(self, data: Data) -> Self {
        Self { data, ..self }
    }

    /// Specify a callback function to be called when the connection is
    /// initialized.
    ///
    /// You can get something from the payload of [`GQL_CONNECTION_INIT` message](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md#gql_connection_init) to create [`Data`].
    /// The data returned by this callback function will be merged with the data
    /// specified by [`with_data`].
    #[must_use]
    pub fn on_connection_init<F, R>(
        self,
        callback: F,
    ) -> GraphQLWebSocket<Sink, Stream, E, F, OnPing>
    where
        F: FnOnce(Value) -> R + Send + 'static,
        R: Future<Output = graphql_turbo::Result<Data>> + Send + 'static,
    {
        GraphQLWebSocket {
            sink: self.sink,
            stream: self.stream,
            executor: self.executor,
            data: self.data,
            on_connection_init: callback,
            on_ping: self.on_ping,
            protocol: self.protocol,
            keepalive_timeout: self.keepalive_timeout,
            connection_init_timeout: self.connection_init_timeout,
            max_operations: self.max_operations,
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
    pub fn on_ping<F, R>(self, callback: F) -> GraphQLWebSocket<Sink, Stream, E, OnConnInit, F>
    where
        F: FnOnce(Option<&Data>, Option<Value>) -> R + Clone + Send + 'static,
        R: Future<Output = Result<Option<Value>>> + Send + 'static,
    {
        GraphQLWebSocket {
            sink: self.sink,
            stream: self.stream,
            executor: self.executor,
            data: self.data,
            on_connection_init: self.on_connection_init,
            on_ping: callback,
            protocol: self.protocol,
            keepalive_timeout: self.keepalive_timeout,
            connection_init_timeout: self.connection_init_timeout,
            max_operations: self.max_operations,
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
    pub async fn serve(self)
    where
        Sink: Send,
        Stream: Send,
    {
        let input = pin!(self.stream);
        let sink = pin!(self.sink);
        let output = pin!(
            graphql_turbo::http::WebSocket::new(self.executor, Input(input), self.protocol.0)
                .connection_data(self.data)
                .on_connection_init(self.on_connection_init)
                .on_ping(self.on_ping)
                .keepalive_timeout(TokioTimer::default(), self.keepalive_timeout)
                .connection_init_timeout(TokioTimer::default(), self.connection_init_timeout)
                .max_operations(self.max_operations)
        );
        Forward {
            output,
            sink,
            message: None,
            is_sending: false,
        }
        .await;
    }
}

// An application has its own copy of what is generic over its executor, its
// callbacks or its socket. So the sides of a connection are used without their
// types.

/// The messages of the client.
struct Input<'a>(Pin<&'a mut (dyn Stream<Item = Result<Message, Error>> + Send + 'a)>);

impl Stream for Input<'_> {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match ready!(self.0.as_mut().poll_next(cx)) {
                Some(Ok(msg @ (Message::Text(_) | Message::Binary(_)))) => {
                    return Poll::Ready(Some(msg.into_data()));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Poll::Ready(None),
            }
        }
    }
}

/// A sink whose errors only say that it is of no use any more.
trait Output {
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>>;

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Closed>;

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Closed>>;
}

struct Closed;

impl<S: Sink<Message>> Output for S {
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

/// Sends the messages of the server, each once the one before it is out, until
/// there are no more or the client is gone.
struct Forward<'a> {
    output: Pin<&'a mut (dyn Stream<Item = WsMessage> + Send + 'a)>,
    sink: Pin<&'a mut (dyn Output + Send + 'a)>,
    /// The message that waits for the sink.
    message: Option<Message>,
    /// Whether the last message is not out yet.
    is_sending: bool,
}

impl Forward<'_> {
    fn poll_send(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        if !self.is_sending {
            return Poll::Ready(Ok(()));
        }
        if self.message.is_some() {
            ready!(self.sink.as_mut().poll_ready(cx))?;
            if let Some(message) = self.message.take() {
                self.sink.as_mut().start_send(message)?;
            }
        }
        ready!(self.sink.as_mut().poll_flush(cx))?;
        self.is_sending = false;
        Poll::Ready(Ok(()))
    }
}

impl Future for Forward<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            if ready!(self.poll_send(cx)).is_err() {
                return Poll::Ready(());
            }
            match ready!(self.output.as_mut().poll_next(cx)) {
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

    use futures_util::{stream, task::noop_waker};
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
