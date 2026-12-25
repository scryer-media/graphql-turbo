use std::{
    convert::Infallible,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    BoxError,
    body::{Body, HttpBody},
    http::{Request as HttpRequest, Response as HttpResponse, StatusCode},
    response::IntoResponse,
};
use bytes::Bytes;
use futures_util::{
    StreamExt,
    future::{self, BoxFuture},
    stream::{self, BoxStream},
};
use graphql_turbo::{
    BatchRequest, Executor, Request, Response,
    http::{RequestOptions, create_multipart_mixed_stream, is_accept_multipart_mixed},
    runtime::TokioTimer,
};
use tower_service::Service;

use crate::{
    GraphQLResponse,
    extract::{self, read_batch, rejection::GraphQLRejection},
};

/// A GraphQL service.
#[derive(Clone)]
pub struct GraphQL<E> {
    executor: E,
    options: Option<RequestOptions>,
}

impl<E> GraphQL<E> {
    /// Create a GraphQL handler.
    pub fn new(executor: E) -> Self {
        Self {
            executor,
            options: None,
        }
    }

    /// Set what is accepted as a request. By default this comes from the layer
    /// `axum::Extension(options)`, if there is one.
    #[must_use]
    pub fn options(self, options: RequestOptions) -> Self {
        Self {
            options: Some(options),
            ..self
        }
    }
}

impl<B, E> Service<HttpRequest<B>> for GraphQL<E>
where
    B: HttpBody<Data = Bytes> + Send + 'static,
    B::Data: Into<Bytes>,
    B::Error: Into<BoxError>,
    E: Executor,
{
    type Response = HttpResponse<Body>;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: HttpRequest<B>) -> Self::Future {
        let executor = self.executor.clone();
        let request = read(req.map(Body::new), self.options.clone());
        Box::pin(async move {
            Ok(match request.await {
                Ok(Operation::Batch(request)) => {
                    GraphQLResponse(executor.execute_batch(request).await).into_response()
                }
                Ok(Operation::QueryMultipartMixed(request)) => {
                    query_multipart_mixed(executor.execute(request).await)
                }
                Ok(Operation::MultipartMixed(request)) => {
                    multipart_mixed(executor.execute_stream(request, None))
                }
                Err(response) => response,
            })
        })
    }
}

enum Operation {
    Batch(BatchRequest),
    /// The client takes the responses as the parts of a `multipart/mixed` body.
    MultipartMixed(Request),
    /// The same, for a request that can only be a query.
    QueryMultipartMixed(Request),
}

fn read(
    req: HttpRequest<Body>,
    options: Option<RequestOptions>,
) -> BoxFuture<'static, Result<Operation, HttpResponse<Body>>> {
    Box::pin(async move {
        let is_accept_multipart_mixed = req
            .headers()
            .get("accept")
            .and_then(|value| value.to_str().ok())
            .map(is_accept_multipart_mixed)
            .unwrap_or_default();

        let mut options = options.unwrap_or_else(|| extract::options(&req));
        options.allow_batch &= !is_accept_multipart_mixed;
        let request = read_batch(req, options).await.and_then(|request| {
            Ok(if is_accept_multipart_mixed {
                let request = request.into_single()?;
                if request.queries_only {
                    Operation::QueryMultipartMixed(request)
                } else {
                    Operation::MultipartMixed(request)
                }
            } else {
                Operation::Batch(request)
            })
        });
        request.map_err(|err| GraphQLRejection(err).into_response())
    })
}

fn query_multipart_mixed(response: Response) -> HttpResponse<Body> {
    if response.http_status() == StatusCode::OK {
        multipart_mixed(stream::once(future::ready(response)).boxed())
    } else {
        GraphQLResponse(response.into()).into_response()
    }
}

fn multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse<Body> {
    let parts =
        create_multipart_mixed_stream(responses, TokioTimer::default(), Duration::from_secs(30));
    HttpResponse::builder()
        .header("content-type", "multipart/mixed; boundary=graphql")
        .body(Body::from_stream(parts.map(Ok::<_, std::io::Error>)))
        .expect("BUG: invalid response")
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema};

    use super::*;

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn change(&self) -> i32 {
            panic!("this must not be executed")
        }
    }

    fn call(accept: &str, query: &str) -> HttpResponse<Body> {
        let schema = Schema::new(Query, Mutation, EmptySubscription);
        let request = HttpRequest::get(format!("/?query={query}"))
            .header("accept", accept)
            .header("x-graphql-turbo-preflight", "1")
            .body(Body::empty())
            .unwrap();
        let response = GraphQL::new(schema).call(request).now_or_never();
        response.unwrap().unwrap()
    }

    #[test]
    fn get_only_executes_queries() {
        for accept in ["application/json", "multipart/mixed"] {
            assert_eq!(call(accept, "%7Bvalue%7D").status(), 200);
            let refused = call(accept, "mutation%7Bchange%7D");
            assert_eq!(refused.status(), 405);
            assert_eq!(refused.headers()["allow"], "POST");
            assert_eq!(
                refused.headers()["content-type"],
                "application/graphql-response+json"
            );
        }
    }

    #[test]
    fn options_of_the_service_come_before_those_of_a_layer() {
        let status = |service: GraphQL<_>| {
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
        let service = GraphQL::new(Schema::new(Query, EmptyMutation, EmptySubscription));
        assert_eq!(status(service.clone()), 200);
        assert_eq!(status(service.options(RequestOptions::default())), 400);
    }
}
