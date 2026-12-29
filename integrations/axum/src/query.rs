// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    convert::Infallible,
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    BoxError,
    body::{Body, HttpBody},
    http::{Request as HttpRequest, Response as HttpResponse, request::Parts},
};
use bytes::Bytes;
use futures_util::future::BoxFuture;
use graphql_turbo::{
    AnyExecutor, Data, Executor,
    http::{IncomingRequest, RequestOptions},
    runtime::{TokioSpawner, TokioTimer},
};
use tower_service::Service;

use crate::{
    extract::{self, RequestData},
    response,
};

/// A GraphQL service.
///
/// A program compiles less of it than of a handler with the extractors, as nothing
/// in it depends on a type of the program.
pub struct GraphQL {
    executor: AnyExecutor,
    options: Option<Arc<RequestOptions>>,
    request_data: Option<RequestData>,
}

// A derived one is compiled again in every program that serves a schema.
impl Clone for GraphQL {
    fn clone(&self) -> Self {
        Self {
            executor: self.executor.clone(),
            options: self.options.clone(),
            request_data: self.request_data.clone(),
        }
    }
}

impl GraphQL {
    /// Create a GraphQL handler.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            options: None,
            request_data: None,
        }
    }

    /// Set what is accepted as a request. By default this comes from the layer
    /// [`GraphQLOptions`](crate::GraphQLOptions), if there is one.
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
    /// For what takes longer, like to look up a session, let a layer do that and
    /// put the result into the extensions of the request.
    ///
    /// ```
    /// use axum::http::{HeaderMap, header::AUTHORIZATION};
    /// use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};
    /// use graphql_turbo_axum::GraphQL;
    ///
    /// struct Token(String);
    ///
    /// fn token(headers: &HeaderMap) -> Option<Token> {
    ///     let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    ///     Some(Token(value.strip_prefix("Bearer ")?.to_owned()))
    /// }
    ///
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    /// # let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let service = GraphQL::new(schema).request_data(|parts, data| {
    ///     if let Some(token) = token(&parts.headers) {
    ///         data.insert(token);
    ///     }
    /// });
    /// ```
    #[must_use]
    pub fn request_data(self, set: impl Fn(&Parts, &mut Data) + Send + Sync + 'static) -> Self {
        Self {
            request_data: Some(Arc::new(set)),
            ..self
        }
    }

    fn serve(
        &self,
        req: HttpRequest<Body>,
    ) -> BoxFuture<'static, Result<HttpResponse<Body>, Infallible>> {
        let (parts, body) = req.into_parts();
        let options = match &self.options {
            Some(options) => RequestOptions::clone(options),
            None => extract::options(&parts.extensions),
        };
        let request = IncomingRequest::new(&extract::head(&parts), options, || extract::body(body));
        let executor = self.executor.clone();
        let request_data = self.request_data.clone().map(|set| (set, Box::new(parts)));
        Box::pin(async move {
            let exchange = match request {
                Ok(request) => request.exchange().await,
                Err(refusal) => Err(refusal),
            };
            let answer = match exchange {
                Ok(mut exchange) => {
                    if let Some((set, parts)) = request_data {
                        exchange.data_mut().for_each(|data| set(&parts, data));
                    }
                    let (spawner, timer) = (TokioSpawner::default(), TokioTimer::default());
                    exchange.execute(executor, spawner, timer).await
                }
                Err(refusal) => refusal.to_http(),
            };
            Ok(answer.map(response::body))
        })
    }
}

impl<B> Service<HttpRequest<B>> for GraphQL
where
    B: HttpBody<Data = Bytes> + Send + 'static,
    B::Data: Into<Bytes>,
    B::Error: Into<BoxError>,
{
    type Response = HttpResponse<Body>;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: HttpRequest<B>) -> Self::Future {
        self.serve(req.map(Body::new))
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use graphql_turbo::{Context, EmptyMutation, EmptySubscription, Object, Schema};

    use super::*;

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }

        async fn sets(&self, ctx: &Context<'_>) -> i32 {
            ctx.append_http_header("set-cookie", "a=1");
            ctx.append_http_header("set-cookie", "b=2");
            1
        }
    }

    /// A header can come more than once, in the request and in the response.
    #[test]
    fn headers_are_lists() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let mixed = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;
        let request = HttpRequest::get("/?query=%7Bsets%7D")
            .header("accept", "text/html")
            .header("accept", mixed)
            .header("x-graphql-turbo-preflight", "1")
            .body(Body::empty())
            .unwrap();
        let response = GraphQL::new(schema).call(request).now_or_never();
        let response = response.unwrap().unwrap();
        let headers = response.headers();
        assert_eq!(headers["content-type"], "multipart/mixed; boundary=graphql");
        let cookies: Vec<_> = headers.get_all("set-cookie").iter().collect();
        assert_eq!(cookies, ["a=1", "b=2"]);
    }

    #[test]
    fn options_of_the_service_come_before_those_of_a_layer() {
        let status = |service: GraphQL| {
            let request = HttpRequest::get("/?query=%7Bvalue%7D")
                .extension(RequestOptions::default().preflight_check(false))
                .body(Body::empty())
                .unwrap();
            let mut service = service;
            service
                .call(request)
                .now_or_never()
                .unwrap()
                .unwrap()
                .status()
        };
        let service = GraphQL::new(Schema::new(Query, EmptyMutation, EmptySubscription).unwrap());
        assert_eq!(status(service.clone()), 200);
        assert_eq!(status(service.options(RequestOptions::default())), 400);
    }
}
