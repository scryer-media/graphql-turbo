// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    convert::Infallible,
    error::Error as _,
    future::{self, Future},
    pin::Pin,
    sync::Arc,
};

use axum::{
    Error,
    body::Body,
    extract::{
        FromRequestParts,
        ws::{CloseFrame, Message},
    },
    http::{Request, Response, StatusCode, request::Parts},
    response::IntoResponse,
};
use bytes::Bytes;
use futures_util::{Sink, Stream, future::BoxFuture, ready};
use graphql_turbo::{
    AnyExecutor, Data, Executor,
    futures_util::task::{Context, Poll},
    http::{
        AcceptedWebSocket, RequestOptions, WebSocketConnection, WebSocketOptions, WsClosed,
        WsFrame, WsMessage, WsTransport,
    },
    runtime::{Spawn, TokioSpawner, TokioTimer},
};
use tower_service::Service;
#[cfg(feature = "tracing")]
use tracing::{Instrument, Span};

use crate::{
    extract::{self, RequestData},
    rejection::WebSocketRejection,
    socket::{self, Socket},
};

/// A request for a WebSocket that is let in, for a handler of your own with a
/// [`GraphQLWebSocket`].
///
/// As an extractor this takes the [`WebSocketOptions`] from the extensions of the request,
/// where `axum::Extension(options)` puts them as a layer, or has the defaults. A handler
/// with options of its own calls [`accept`](Self::accept).
///
/// A server that stops with a [`Shutdown`](graphql_turbo::http::Shutdown) waits from now on
/// until the connection is over, or until this is dropped.
#[derive(Debug)]
pub struct GraphQLProtocol(AcceptedWebSocket);

impl GraphQLProtocol {
    /// Decides whether a request may open a connection with these options.
    ///
    /// ```
    /// use axum::{
    ///     extract::{State, WebSocketUpgrade},
    ///     http::request::Parts,
    ///     response::{IntoResponse, Response},
    /// };
    /// use graphql_turbo::{
    ///     AnyExecutor, Data,
    ///     http::{ALL_WEBSOCKET_PROTOCOLS, WebSocketOptions},
    /// };
    /// use graphql_turbo_axum::{GraphQLProtocol, GraphQLWebSocket, rejection::WebSocketRejection};
    ///
    /// async fn subscribe(
    ///     State(schema): State<AnyExecutor>,
    ///     parts: Parts,
    ///     upgrade: WebSocketUpgrade,
    /// ) -> Result<Response, WebSocketRejection> {
    ///     let options = WebSocketOptions::default()
    ///         .on_connection_init(async |_payload| Ok(Data::default()));
    ///     let protocol = GraphQLProtocol::accept(&parts, &options)?;
    ///     Ok(upgrade
    ///         .protocols(ALL_WEBSOCKET_PROTOCOLS)
    ///         .on_upgrade(|socket| GraphQLWebSocket::new(socket, schema, protocol).serve()))
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// If the page may not open one, if the client knows neither protocol, or if the server
    /// stops.
    pub fn accept(parts: &Parts, options: &WebSocketOptions) -> Result<Self, WebSocketRejection> {
        let accepted = options.accept(&extract::head(parts));
        accepted.map(Self).map_err(WebSocketRejection)
    }
}

impl<S> FromRequestParts<S> for GraphQLProtocol
where
    S: Send + Sync,
{
    type Rejection = WebSocketRejection;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        future::ready(from_parts(parts))
    }
}

fn from_parts(parts: &Parts) -> Result<GraphQLProtocol, WebSocketRejection> {
    match parts.extensions.get::<WebSocketOptions>() {
        Some(options) => GraphQLProtocol::accept(parts, options),
        None => GraphQLProtocol::accept(parts, &WebSocketOptions::default()),
    }
}

/// A GraphQL subscription service.
///
/// A program compiles less of it than of a handler with [`GraphQLWebSocket`], as
/// nothing in it depends on a type of the program.
pub struct GraphQLSubscription {
    executor: AnyExecutor,
    options: WebSocketOptions,
    request_data: Option<RequestData>,
}

// A derived one is compiled again in every program that serves a schema.
impl Clone for GraphQLSubscription {
    fn clone(&self) -> Self {
        Self {
            executor: self.executor.clone(),
            options: self.options.clone(),
            request_data: self.request_data.clone(),
        }
    }
}

impl GraphQLSubscription {
    /// Create a GraphQL subscription service.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            options: WebSocketOptions::default(),
            request_data: None,
        }
    }

    /// Sets what the connections have in common: callbacks, limits, times and which web
    /// pages may open one.
    ///
    /// How long a message can be comes from the layer
    /// [`GraphQLOptions`](crate::GraphQLOptions).
    ///
    /// ```
    /// use graphql_turbo::http::{OriginPolicy, WebSocketOptions};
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
    /// let options = WebSocketOptions::default().origin_policy(origins);
    /// let subscriptions = GraphQLSubscription::new(schema).options(options);
    /// ```
    #[must_use]
    pub fn options(self, options: WebSocketOptions) -> Self {
        Self { options, ..self }
    }

    /// Puts data that comes from the HTTP request into each connection, which a
    /// resolver finds with `Context::data`. It is called before the connection is
    /// accepted.
    ///
    /// The data of [`on_connection_init`](WebSocketOptions::on_connection_init) is added to it, and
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
    pub fn request_data(self, set: impl Fn(&Parts, &mut Data) + Send + Sync + 'static) -> Self {
        Self {
            request_data: Some(Arc::new(set)),
            ..self
        }
    }

    /// Starts a connection, in a handler of your own. The response is the refusal if the
    /// request may not open one.
    pub fn start(&self, parts: Parts) -> impl Future<Output = Response<Body>> + Send + use<> {
        self.start_with_data(parts, Data::default())
    }

    /// Starts a connection with data that the handler has, like that of a session
    /// it waited for. That of [`request_data`](Self::request_data) is added to it.
    ///
    /// ```
    /// use axum::{
    ///     extract::State,
    ///     http::request::Parts,
    ///     response::{IntoResponse, Response},
    /// };
    /// use graphql_turbo::Data;
    /// use graphql_turbo_axum::GraphQLSubscription;
    /// # struct Session;
    /// # async fn session(_: &Parts) -> Result<Session, Response> { Ok(Session) }
    ///
    /// async fn subscribe(
    ///     State(subscriptions): State<GraphQLSubscription>,
    ///     parts: Parts,
    /// ) -> Result<Response, Response> {
    ///     let mut data = Data::default();
    ///     data.insert(session(&parts).await?);
    ///     Ok(subscriptions.start_with_data(parts, data).await)
    /// }
    /// ```
    pub fn start_with_data(
        &self,
        parts: Parts,
        data: Data,
    ) -> impl Future<Output = Response<Body>> + Send + use<> {
        let answer = answer(parts, self.clone(), data);
        async move { answer.await.unwrap_or_else(|never| match never {}) }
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
        answer(req.into_parts().0, self.clone(), Data::default())
    }
}

/// This is boxed where nothing is generic. A program compiles what is in a future that a
/// generic function has.
fn answer(
    parts: Parts,
    service: GraphQLSubscription,
    data: Data,
) -> BoxFuture<'static, Result<Response<Body>, Infallible>> {
    let answer = upgrade(parts, service, data);
    Box::pin(async move { Ok(answer.await.unwrap_or_else(|refused| refused)) })
}

async fn upgrade(
    mut parts: Parts,
    service: GraphQLSubscription,
    mut data: Data,
) -> Result<Response<Body>, Response<Body>> {
    let GraphQLProtocol(accepted) =
        GraphQLProtocol::accept(&parts, &service.options).map_err(IntoResponse::into_response)?;
    let (response, upgrade) = socket::accept(&mut parts, accepted.protocol()).await?;
    if let Some(set) = &service.request_data {
        set(&parts, &mut data);
    }

    #[cfg(feature = "tracing")]
    let span = Span::current();

    let request_options = extract::options(&parts.extensions);
    let socket = Socket::new(upgrade, &accepted, request_options.max_json_size);
    let task = WebSocketConnection::new(service.executor, accepted)
        .request_options(&request_options)
        .connection_data(data)
        .serve(socket, TokioTimer::default());
    #[cfg(feature = "tracing")]
    let task = task.instrument(span);
    TokioSpawner::current()
        .spawn_obj(Box::pin(task).into())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    Ok(response)
}

/// A Websocket connection for GraphQL subscription.
///
/// This is for a handler of your own that upgrades the connection. Its
/// [`GraphQLProtocol`] has the [`WebSocketOptions`], and has checked with them where the web
/// page is from. A handler that only needs data of its own for the connection is served
/// better by [`GraphQLSubscription::start_with_data`].
///
/// The handler sets `max_frame_size`, `max_message_size` and `read_buffer_size` of the
/// [`WebSocketUpgrade`](axum::extract::WebSocketUpgrade), as those of the options are for the
/// socket of a [`GraphQLSubscription`]. Without them axum makes
/// place for a frame of 16 MiB as soon as a client says that it sends one, and each
/// connection keeps 128 KiB to read into.
///
/// The socket has to come with the ping frames of the client, as that of axum does. Then an
/// answer to one is out before more is read, and
/// [`write_timeout`](WebSocketOptions::write_timeout) is for these answers too. If your
/// handler reads the socket itself, or leaves the ping frames out of the stream, nothing here
/// knows of the answers, and they pile up in the socket when the client does not take them.
/// Set `max_write_buffer_size` of the `WebSocketUpgrade` then, which has no limit by default.
/// It has to be more than its `write_buffer_size` and the longest message that is sent
/// together, as the socket refuses a message that has no place.
///
/// A socket of axum keeps its buffers until it is closed: as much as the longest frame of
/// the client and the longest message that was sent. That of a [`GraphQLSubscription`] gives
/// them back.
pub struct GraphQLWebSocket {
    connection: WebSocketConnection,
    // An application has its own copy of what is generic over its executor or its socket. So a connection is used without their types.
    socket: Box<dyn WsTransport + Send>,
}

impl GraphQLWebSocket {
    /// Create a [`GraphQLWebSocket`] object.
    pub fn new<S>(stream: S, executor: impl Executor, protocol: GraphQLProtocol) -> Self
    where
        S: Stream<Item = Result<Message, Error>> + Sink<Message> + Send + 'static,
    {
        Self {
            connection: WebSocketConnection::new(executor.into_any(), protocol.0),
            socket: Box::new(Messages(Box::pin(stream))),
        }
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
        Self::new(pair, executor, protocol)
    }

    /// Sets how many bytes and how many values a message of the client has, which are
    /// `max_json_size` and `max_json_values` of the options. The connection is closed when
    /// one has more. A [`GraphQLSubscription`] takes them from the request.
    #[must_use]
    pub fn request_options(self, options: &RequestOptions) -> Self {
        Self {
            connection: self.connection.request_options(options),
            ..self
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

    /// Processing subscription requests.
    pub fn serve(self) -> BoxFuture<'static, ()> {
        Box::pin(self.connection.serve(self.socket, TokioTimer::default()))
    }
}

/// A socket of axum, or anything else with its messages.
struct Messages<S>(Pin<Box<S>>);

impl<S> WsTransport for Messages<S>
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message>,
{
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        Poll::Ready(match ready!(self.0.as_mut().poll_next(cx)) {
            Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                Some(WsFrame::Message(message.into_data()))
            }
            // These have an answer already, which the connection flushes before it reads on.
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_))) => {
                Some(WsFrame::Alive)
            }
            Some(Err(error)) if is_too_large(&error) => Some(WsFrame::TooLarge),
            Some(Err(_)) | None => None,
        })
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.0.as_mut().poll_ready(cx).map_err(|_| WsClosed)
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        let message = match message {
            WsMessage::Text(text) => Message::Text(text.into()),
            // It says that it takes none.
            WsMessage::Part { .. } => return Err(WsClosed),
            WsMessage::Ping => Message::Ping(Bytes::new()),
            WsMessage::Pong(payload) => Message::Pong(payload),
            WsMessage::Close(code, reason) => Message::Close(Some(CloseFrame {
                code: code.code(),
                reason: reason.into(),
            })),
        };
        self.0.as_mut().start_send(message).map_err(|_| WsClosed)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.0.as_mut().poll_flush(cx).map_err(|_| WsClosed)
    }

    /// A message of axum is always a whole one.
    fn takes_parts(&self) -> bool {
        false
    }
}

/// axum has the error of its WebSocket library without naming its type.
fn is_too_large(error: &Error) -> bool {
    let error = error.source().and_then(|error| error.downcast_ref());
    error.is_some_and(socket::is_too_large)
}

/// The two halves of a socket.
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

    fn protocol() -> GraphQLProtocol {
        let request = Request::builder().header("sec-websocket-protocol", "graphql-transport-ws");
        let parts = request.body(()).unwrap().into_parts().0;
        GraphQLProtocol::accept(&parts, &WebSocketOptions::default()).unwrap()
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
                protocol(),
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
