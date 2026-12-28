// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::{Future, Ready, ready},
    pin::Pin,
    str::FromStr,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use actix_web::{Error, Handler, HttpRequest, HttpResponse, web, web::Bytes};
use futures_util::{Stream, StreamExt, future::BoxFuture};
use graphql_turbo::{
    AnyExecutor, Data, Executor, Result, Value,
    http::{
        DEFAULT_CONNECTION_INIT_TIMEOUT, DEFAULT_MAX_OPERATIONS, DEFAULT_MAX_OPERATIONS_SIZE,
        OriginPolicy, WebSocket, WebSocketProtocols, WsMessage,
    },
    runtime::TokioTimer,
};
use tokio::sync::mpsc;

use crate::handler::RequestData;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// How many messages of a client wait while a callback of the connection runs.
/// Nothing more is read then.
const MAX_WAITING: usize = 16;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct ParseGraphQLProtocolError;

impl std::fmt::Display for ParseGraphQLProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("failed to parse graphql protocol")
    }
}

impl std::error::Error for ParseGraphQLProtocolError {}

/// A handler for subscriptions over WebSockets.
///
/// One of these is for all connections. It is a handler itself, or
/// [`start`](Self::start) is called in one:
///
/// ```
/// use actix_web::{App, web};
/// use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
/// use graphql_turbo_actix_web::GraphQLSubscription;
///
/// # struct Query;
/// # #[Object]
/// # impl Query {
/// #     async fn value(&self) -> i32 { 1 }
/// # }
/// # let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let app = App::new().route("/ws", web::get().to(GraphQLSubscription::new(schema)));
/// ```
#[derive(Clone)]
pub struct GraphQLSubscription {
    executor: AnyExecutor,
    settings: Arc<Settings>,
}

/// What all connections of a handler have.
#[derive(Clone)]
struct Settings {
    request_data: Option<RequestData>,
    on_connection_init: Option<OnInit>,
    on_ping: Option<OnPing>,
    keepalive_timeout: Option<Duration>,
    connection_init_timeout: Option<Duration>,
    max_operations: usize,
    max_operations_size: usize,
    origin_policy: OriginPolicy,
}

type OnInit = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Data>> + Send + Sync>;

type OnPing = Arc<
    dyn Fn(Option<&Data>, Option<Value>) -> BoxFuture<'static, Result<Option<Value>>> + Send + Sync,
>;

/// The messages of the client.
struct Received(mpsc::Receiver<Bytes>);

impl Stream for Received {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        self.0.poll_recv(cx)
    }
}

impl GraphQLSubscription {
    /// Create a handler for subscriptions.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            settings: Arc::new(Settings {
                request_data: None,
                on_connection_init: None,
                on_ping: None,
                keepalive_timeout: None,
                connection_init_timeout: Some(DEFAULT_CONNECTION_INIT_TIMEOUT),
                max_operations: DEFAULT_MAX_OPERATIONS,
                max_operations_size: DEFAULT_MAX_OPERATIONS_SIZE,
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
    /// use actix_web::{App, HttpRequest, web};
    /// use graphql_turbo::*;
    /// use graphql_turbo_actix_web::GraphQLSubscription;
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    ///
    /// struct Token(String);
    ///
    /// fn token(request: &HttpRequest, data: &mut Data) {
    ///     let token = request.headers().get("authorization");
    ///     if let Some(Ok(token)) = token.map(|value| value.to_str()) {
    ///         data.insert(Token(token.to_owned()));
    ///     }
    /// }
    ///
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let subscriptions = GraphQLSubscription::new(schema).request_data(token);
    /// let app = App::new().route("/ws", web::get().to(subscriptions));
    /// ```
    #[must_use]
    pub fn request_data(
        mut self,
        set: impl Fn(&HttpRequest, &mut Data) + Send + Sync + 'static,
    ) -> Self {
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
    /// use graphql_turbo_actix_web::GraphQLSubscription;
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

    /// Starts a connection, in a handler of your own.
    ///
    /// A message can have
    /// [`max_json_size`](graphql_turbo::http::RequestOptions::max_json_size) bytes,
    /// as set in the `app_data`, whether it comes in one frame or in several.
    pub fn start(
        &self,
        request: &HttpRequest,
        stream: web::Payload,
    ) -> Result<HttpResponse, Error> {
        self.start_with_data(request, stream, Data::default())
    }

    /// Starts a connection with data that the handler has, like that of a session
    /// it waited for. That of [`request_data`](Self::request_data) is added to it.
    ///
    /// ```
    /// use actix_web::{HttpRequest, HttpResponse, web};
    /// use graphql_turbo::Data;
    /// use graphql_turbo_actix_web::GraphQLSubscription;
    /// # struct Session;
    /// # async fn session(_: &HttpRequest) -> actix_web::Result<Session> { Ok(Session) }
    ///
    /// async fn index_ws(
    ///     subscriptions: web::Data<GraphQLSubscription>,
    ///     request: HttpRequest,
    ///     payload: web::Payload,
    /// ) -> actix_web::Result<HttpResponse> {
    ///     let mut data = Data::default();
    ///     data.insert(session(&request).await?);
    ///     subscriptions.start_with_data(&request, payload, data)
    /// }
    /// ```
    pub fn start_with_data(
        &self,
        request: &HttpRequest,
        stream: web::Payload,
        mut data: Data,
    ) -> Result<HttpResponse, Error> {
        let settings = &*self.settings;
        let headers = request.headers().iter();
        let headers = headers.map(|(name, value)| (name.as_str(), value.as_bytes()));
        let authority = request
            .uri()
            .authority()
            .map(|authority| authority.as_str());
        settings
            .origin_policy
            .check(headers, authority)
            .map_err(actix_web::error::ErrorForbidden)?;
        let protocol = protocol(request)?;
        if let Some(set) = &settings.request_data {
            set(request, &mut data);
        }
        let (tx, rx) = mpsc::channel(MAX_WAITING);
        let mut connection = WebSocket::new(self.executor.clone(), Received(rx), protocol)
            .connection_data(data)
            .keepalive_timeout(TokioTimer::default(), settings.keepalive_timeout)
            .connection_init_timeout(TokioTimer::default(), settings.connection_init_timeout)
            .max_operations(settings.max_operations)
            .max_operations_size(settings.max_operations_size)
            .max_json_values(crate::request::options(request).max_json_values);
        if let Some(callback) = settings.on_connection_init.clone() {
            connection = connection.on_connection_init(move |payload| callback(payload));
        }
        if let Some(callback) = settings.on_ping.clone() {
            connection = connection.on_ping(move |data, payload| callback(data, payload));
        }
        serve(request, stream, protocol, tx, connection)
    }
}

impl Handler<(HttpRequest, web::Payload)> for GraphQLSubscription {
    type Output = Result<HttpResponse, Error>;
    type Future = Ready<Self::Output>;

    fn call(&self, (request, stream): (HttpRequest, web::Payload)) -> Self::Future {
        ready(self.start(&request, stream))
    }
}

fn protocol(request: &HttpRequest) -> Result<WebSocketProtocols, Error> {
    request
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|value| value.to_str().ok())
        .and_then(|protocols| {
            protocols
                .split(',')
                .find_map(|p| WebSocketProtocols::from_str(p.trim()).ok())
        })
        .ok_or_else(|| actix_web::error::ErrorBadRequest(ParseGraphQLProtocolError))
}

/// Hands the messages of the client over to `tx`, and what `gql_stream` makes
/// of them back to the client.
fn serve(
    request: &HttpRequest,
    stream: web::Payload,
    protocol: WebSocketProtocols,
    tx: mpsc::Sender<Bytes>,
    mut gql_stream: WebSocket<Received>,
) -> Result<HttpResponse, Error> {
    let max_message_size = crate::request::options(request).max_json_size;
    let (mut response, mut session, msg_stream) = actix_ws::handle(request, stream)?;

    // Echo back the negotiated subprotocol so clients can verify it.
    response.headers_mut().insert(
        actix_http::header::HeaderName::from_static("sec-websocket-protocol"),
        actix_http::header::HeaderValue::from_static(protocol.sec_websocket_protocol()),
    );

    actix_web::rt::spawn(async move {
        let mut last_heartbeat = Instant::now();
        let mut continuation: Vec<u8> = Vec::new();
        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + HEARTBEAT_INTERVAL,
            HEARTBEAT_INTERVAL,
        );

        // A frame has a limit of its own, which is lower.
        let mut msg_stream = Box::pin(msg_stream.max_frame_size(max_message_size));

        loop {
            tokio::select! {
                // Dropped when another branch is first, this loses nothing: the place that it
                // has is free again, and what `msg_stream` read stays in it. It waits for a
                // place itself, so that it is asked again once there is one.
                (place, ws_msg) = async { (tx.reserve().await, msg_stream.next().await) } => {
                    let Ok(place) = place else { break };
                    match ws_msg {
                        Some(Ok(actix_ws::Message::Ping(bytes))) => {
                            last_heartbeat = Instant::now();
                            if session.pong(&bytes).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(actix_ws::Message::Pong(_))) => {
                            last_heartbeat = Instant::now();
                        }
                        Some(Ok(actix_ws::Message::Text(text))) => {
                            if text.len() > max_message_size {
                                let _ = session.close(Some(too_large())).await;
                                break;
                            }
                            place.send(text.into_bytes());
                        }
                        Some(Ok(actix_ws::Message::Binary(bytes))) => {
                            if bytes.len() > max_message_size {
                                let _ = session.close(Some(too_large())).await;
                                break;
                            }
                            place.send(bytes);
                        }
                        Some(Ok(actix_ws::Message::Continuation(item))) => {
                            let (actix_ws::Item::FirstText(bytes)
                            | actix_ws::Item::FirstBinary(bytes)
                            | actix_ws::Item::Continue(bytes)
                            | actix_ws::Item::Last(bytes)) = &item;
                            if continuation.len() + bytes.len() > max_message_size {
                                let _ = session.close(Some(too_large())).await;
                                break;
                            }
                            match item {
                                actix_ws::Item::FirstText(bytes)
                                | actix_ws::Item::FirstBinary(bytes) => {
                                    continuation = bytes.to_vec();
                                }
                                actix_ws::Item::Continue(bytes) => {
                                    continuation.extend_from_slice(&bytes);
                                }
                                actix_ws::Item::Last(bytes) => {
                                    continuation.extend_from_slice(&bytes);
                                    let message = std::mem::take(&mut continuation);
                                    place.send(message.into());
                                }
                            }
                        }
                        Some(Ok(actix_ws::Message::Close(_))) | None => break,
                        Some(Err(actix_ws::ProtocolError::Overflow)) => {
                            let _ = session.close(Some(too_large())).await;
                            break;
                        }
                        Some(Err(_)) => break,
                        _ => {}
                    }
                }
                gql_response = gql_stream.next() => {
                    match gql_response {
                        Some(WsMessage::Text(text)) => {
                            if session.text(text).await.is_err() {
                                break;
                            }
                        }
                        Some(WsMessage::Close(code, msg)) => {
                            let _ = session
                                .close(Some(actix_ws::CloseReason {
                                    code: actix_ws::CloseCode::from(code),
                                    description: Some(msg),
                                }))
                                .await;
                            break;
                        }
                        None => break,
                    }
                }
                _ = heartbeat.tick() => {
                    // What the client answered is not read yet.
                    if tx.capacity() == 0 {
                        last_heartbeat = Instant::now();
                    }
                    if Instant::now().duration_since(last_heartbeat) > CLIENT_TIMEOUT {
                        break;
                    }
                    if session.ping(b"").await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    Ok(response)
}

fn too_large() -> actix_ws::CloseReason {
    actix_ws::CloseReason {
        code: actix_ws::CloseCode::Size,
        description: Some("The message is too large".to_string()),
    }
}
