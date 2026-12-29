// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{convert::Infallible, future::Future, sync::Arc};

use axum::{
    body::Body,
    http::{Request, Response, StatusCode, request::Parts},
    response::IntoResponse,
};
use futures_util::future::BoxFuture;
use graphql_turbo::{
    AnyExecutor, Data, Executor,
    futures_util::task::{Context, Poll},
    http::{WebSocketConnection, WebSocketOptions},
    runtime::Runtime,
};
use tower_service::Service;
#[cfg(feature = "tracing")]
use tracing::{Instrument, Span};

use crate::{
    extract::{self, RequestData},
    response,
    socket::{self, Socket},
};

/// A GraphQL subscription service.
///
/// It is a service for a route. A handler of your own serves a connection with it too, with
/// [`start_with_data`](Self::start_with_data).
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
    ///
    /// The socket is served in a task of its own. Options that depend on the request are set
    /// before: `subscriptions.clone().options(options).start(parts)`.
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
    let accepted = service.options.accept(&extract::head(&parts));
    let accepted = accepted.map_err(|refusal| refusal.to_http().map(response::body))?;
    let (response, upgrade) = socket::accept(&mut parts, accepted.protocol()).await?;
    if let Some(set) = &service.request_data {
        set(&parts, &mut data);
    }

    #[cfg(feature = "tracing")]
    let span = Span::current();

    let request_options = extract::options(&parts.extensions);
    let socket = Socket::new(upgrade, &accepted, &request_options);
    let runtime = Runtime::tokio();
    let task = WebSocketConnection::new(service.executor, accepted)
        .request_options(&request_options)
        .connection_data(data)
        .serve(socket, &runtime);
    #[cfg(feature = "tracing")]
    let task = task.instrument(span);
    runtime
        .spawn(Box::pin(task))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    Ok(response)
}
