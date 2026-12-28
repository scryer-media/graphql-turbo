// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    future::{Ready, ready},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use actix_web::{
    Error, Handler, HttpRequest, HttpResponse,
    error::InternalError,
    http::header::{HeaderName, HeaderValue},
    web,
};
use actix_ws::{CloseCode, CloseReason, Item, Message, MessageStream, ProtocolError, Session};
use futures_util::{Sink, Stream, ready as poll};
use graphql_turbo::{
    AnyExecutor, Data, Executor, Result,
    http::{WebSocketConnection, WebSocketOptions, WsClosed, WsFrame, WsMessage, WsTransport},
    runtime::TokioTimer,
};

use crate::{handler::RequestData, request};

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
    options: WebSocketOptions,
    request_data: Option<RequestData>,
}

impl GraphQLSubscription {
    /// Create a handler for subscriptions.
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
    /// How long a message can be comes from the
    /// [`RequestOptions`](graphql_turbo::http::RequestOptions) in the `app_data`.
    ///
    /// ```
    /// use graphql_turbo::http::{OriginPolicy, WebSocketOptions};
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
        self,
        set: impl Fn(&HttpRequest, &mut Data) + Send + Sync + 'static,
    ) -> Self {
        Self {
            request_data: Some(Arc::new(set)),
            ..self
        }
    }

    /// Starts a connection, in a handler of your own.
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
        let protocol = self
            .options
            .accept(&request::head(request))
            .map_err(|err| {
                InternalError::from_response(err, request::respond(err.to_response()))
            })?;
        let (mut response, session, frames) = actix_ws::handle(request, stream)?;
        response.headers_mut().insert(
            HeaderName::from_static("sec-websocket-protocol"),
            HeaderValue::from_static(protocol.sec_websocket_protocol()),
        );
        if let Some(set) = &self.request_data {
            set(request, &mut data);
        }
        let socket = Socket {
            session,
            rest: web::Bytes::new(),
            frames: frames.max_frame_size(self.options.frame_limit()),
        };
        let connection = WebSocketConnection::new(self.executor.clone(), protocol)
            .options(&self.options)
            .request_options(&request::options(request))
            .connection_data(data)
            .serve(socket, TokioTimer::default());
        actix_web::rt::spawn(connection);
        Ok(response)
    }
}

impl Handler<(HttpRequest, web::Payload)> for GraphQLSubscription {
    type Output = Result<HttpResponse, Error>;
    type Future = Ready<Self::Output>;

    fn call(&self, (request, stream): (HttpRequest, web::Payload)) -> Self::Future {
        ready(self.start(&request, stream))
    }
}

/// How long a frame is of a message that is sent in several.
const FRAME: usize = 16 * 1024;

struct Socket {
    session: Session,
    /// What is left of a message that is sent in several frames. The session only wakes
    /// the task when it has room for a frame, so this is how the connection notices that
    /// the client takes some of a long message.
    rest: web::Bytes,
    frames: MessageStream,
}

impl Socket {
    fn send(&mut self, message: Message) -> Result<(), WsClosed> {
        Pin::new(&mut self.session)
            .start_send(message)
            .map_err(|_| WsClosed)
    }
}

impl WsTransport for Socket {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        Poll::Ready(Some(
            match poll!(Pin::new(&mut self.frames).poll_next(cx)) {
                Some(Ok(message)) => frame(message),
                Some(Err(ProtocolError::Overflow)) => WsFrame::TooLarge,
                Some(Err(_)) | None => return Poll::Ready(None),
            },
        ))
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        loop {
            poll!(Pin::new(&mut self.session).poll_ready(cx)).map_err(|_| WsClosed)?;
            if self.rest.is_empty() {
                return Poll::Ready(Ok(()));
            }
            let part = self.rest.split_to(FRAME.min(self.rest.len()));
            let item = if self.rest.is_empty() {
                Item::Last(part)
            } else {
                Item::Continue(part)
            };
            self.send(Message::Continuation(item))?;
        }
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        let message = match message {
            WsMessage::Text(text) if text.len() > FRAME => {
                self.rest = text.into();
                Message::Continuation(Item::FirstText(self.rest.split_to(FRAME)))
            }
            WsMessage::Text(text) => Message::Text(text.into()),
            WsMessage::Ping => Message::Ping(web::Bytes::new()),
            WsMessage::Pong(payload) => Message::Pong(payload),
            WsMessage::Close(code, reason) => Message::Close(Some(CloseReason {
                code: CloseCode::from(code.code()),
                description: Some(reason),
            })),
        };
        self.send(message)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        if !self.rest.is_empty() {
            poll!(self.poll_ready(cx))?;
        }
        Pin::new(&mut self.session)
            .poll_flush(cx)
            .map_err(|_| WsClosed)
    }
}

fn frame(message: Message) -> WsFrame {
    let part = |bytes, is_last| WsFrame::Part { bytes, is_last };
    match message {
        Message::Text(text) => WsFrame::Message(text.into_bytes()),
        Message::Binary(bytes) => WsFrame::Message(bytes),
        Message::Continuation(
            Item::FirstText(bytes) | Item::FirstBinary(bytes) | Item::Continue(bytes),
        ) => part(bytes, false),
        Message::Continuation(Item::Last(bytes)) => part(bytes, true),
        Message::Ping(payload) => WsFrame::Ping(payload),
        Message::Pong(_) | Message::Nop => WsFrame::Alive,
        Message::Close(_) => WsFrame::Close,
    }
}
