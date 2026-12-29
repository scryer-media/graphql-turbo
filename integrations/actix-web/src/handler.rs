// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::Arc;

use actix_web::{Handler, HttpRequest, HttpResponse, Result, web};
use futures_util::future::{FutureExt, LocalBoxFuture};
use graphql_turbo::{
    AnyExecutor, Data, Executor,
    http::RequestOptions,
    runtime::{TokioSpawner, TokioTimer},
};

use crate::request;

/// A GraphQL handler.
#[derive(Clone)]
pub struct GraphQL {
    executor: AnyExecutor,
    options: Option<Arc<RequestOptions>>,
    request_data: Option<RequestData>,
}

/// Puts data that comes from the HTTP request into a request or a connection.
pub(crate) type RequestData = Arc<dyn Fn(&HttpRequest, &mut Data) + Send + Sync>;

impl GraphQL {
    /// Create a GraphQL handler.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            options: None,
            request_data: None,
        }
    }

    /// Set what is accepted as a request. By default this comes from the
    /// [`RequestOptions`] in the `app_data`, if there are some.
    #[must_use]
    pub fn options(self, options: RequestOptions) -> Self {
        Self {
            options: Some(Arc::new(options)),
            ..self
        }
    }

    /// Puts data that comes from the HTTP request into each GraphQL request, which
    /// a resolver finds with `Context::data`.
    ///
    /// It is called once the body has been read, and for each request of a batch.
    /// For what takes longer, like to look up a session, let a middleware do that
    /// and put the result into the extensions of the request.
    ///
    /// ```
    /// use actix_web::{HttpRequest, http::header::AUTHORIZATION};
    /// use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
    /// use graphql_turbo_actix_web::GraphQL;
    ///
    /// struct Token(String);
    ///
    /// fn token(request: &HttpRequest) -> Option<Token> {
    ///     let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    ///     Some(Token(value.strip_prefix("Bearer ")?.to_owned()))
    /// }
    ///
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    /// # let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let handler = GraphQL::new(schema).request_data(|request, data| {
    ///     if let Some(token) = token(request) {
    ///         data.insert(token);
    ///     }
    /// });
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
}

impl Handler<(HttpRequest, web::Payload)> for GraphQL {
    type Output = Result<HttpResponse>;
    type Future = LocalBoxFuture<'static, Self::Output>;

    fn call(&self, (http_req, payload): (HttpRequest, web::Payload)) -> Self::Future {
        let options = match &self.options {
            Some(options) => RequestOptions::clone(options),
            None => request::options(&http_req),
        };
        let request = request::incoming(&http_req, &mut payload.into_inner(), options);
        let executor = self.executor.clone();
        let request_data = self.request_data.clone();
        async move {
            let mut exchange = request?.exchange().await.map_err(request::reject)?;
            if let Some(set) = request_data {
                exchange.data_mut().for_each(|data| set(&http_req, data));
            }
            let (spawner, timer) = (TokioSpawner::default(), TokioTimer::default());
            let answer = exchange.execute(executor, spawner, timer);
            Ok(request::respond(answer.await))
        }
        .boxed_local()
    }
}
