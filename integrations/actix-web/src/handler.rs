// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{sync::Arc, time::Duration};

use actix_http::{
    StatusCode,
    header::{CACHE_CONTROL, HeaderValue, VARY},
};
use actix_web::{Handler, HttpRequest, HttpResponse, Result, web};
use futures_util::{
    FutureExt, StreamExt,
    future::{self, LocalBoxFuture},
    stream::{self, BoxStream},
};
use graphql_turbo::{
    AnyExecutor, BatchRequest, Data, Executor, Response,
    http::{accepts_multipart_mixed, create_multipart_mixed_stream},
    runtime::TokioTimer,
};

use crate::request;

/// A GraphQL handler.
#[derive(Clone)]
pub struct GraphQL {
    executor: AnyExecutor,
    request_data: Option<RequestData>,
}

/// Puts data that comes from the HTTP request into a request or a connection.
pub(crate) type RequestData = Arc<dyn Fn(&HttpRequest, &mut Data) + Send + Sync>;

impl GraphQL {
    /// Create a GraphQL handler.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            request_data: None,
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
        // If the client takes the responses as the parts of a `multipart/mixed`
        // body.
        let mixed = wants_parts(&http_req);
        let mut options = request::options(&http_req);
        options.allow_batch &= !mixed;
        let request = request::read(&http_req, &mut payload.into_inner(), options);
        let executor = self.executor.clone();
        let request_data = self.request_data.clone();
        async move {
            let mut request = request.await?;
            if let Some(set) = request_data {
                for request in request.iter_mut() {
                    set(&http_req, &mut request.data);
                }
            }
            if mixed {
                let request = request::single(request)?;
                return Ok(if request.queries_only {
                    query_multipart_mixed(executor.execute(request).await)
                } else {
                    stream_multipart_mixed(executor.execute_stream(request, None))
                });
            }
            let response = match request {
                BatchRequest::Single(request) => executor.execute(request).await.into(),
                batch => executor.execute_batch(batch).await,
            };
            Ok(request::respond(response))
        }
        .boxed_local()
    }
}

fn wants_parts(req: &HttpRequest) -> bool {
    let accept = req.headers().get_all("accept");
    accepts_multipart_mixed(accept.filter_map(|value| value.to_str().ok()))
}

/// The answer has the headers that the same response has as JSON.
fn query_multipart_mixed(mut response: Response) -> HttpResponse {
    if response.http_status().is_success() {
        let headers = response.take_headers_beside_body();
        let mut answer = multipart_mixed(stream::once(future::ready(response)).boxed());
        request::add_headers(&mut answer, &headers);
        answer
    } else {
        request::respond(response.into())
    }
}

/// The headers are sent before the first response is there. So those that the
/// resolvers set are not among them, nor what the fields say of `Cache-Control`: it
/// is `no-store`, and `Vary` is `accept`.
fn stream_multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse {
    let mut answer = multipart_mixed(responses);
    let headers = answer.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(VARY, HeaderValue::from_static("accept"));
    answer
}

fn multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse {
    let parts =
        create_multipart_mixed_stream(responses, TokioTimer::default(), Duration::from_secs(30));
    HttpResponse::build(StatusCode::OK)
        .insert_header(("content-type", "multipart/mixed; boundary=graphql"))
        .streaming(parts.map(Ok::<_, actix_web::Error>))
}
