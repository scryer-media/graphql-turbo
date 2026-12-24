use std::{
    convert::Infallible,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    BoxError,
    body::{Body, HttpBody},
    http::{Request as HttpRequest, Response as HttpResponse},
    response::IntoResponse,
};
use bytes::Bytes;
use futures_util::{StreamExt, future::BoxFuture, stream::BoxStream};
use graphql_turbo::{
    BatchRequest, Executor, Request, Response,
    http::{create_multipart_mixed_stream, is_accept_multipart_mixed},
    runtime::TokioTimer,
};
use tower_service::Service;

use crate::{
    GraphQLResponse,
    extract::{read_batch, rejection::GraphQLRejection},
};

/// A GraphQL service.
#[derive(Clone)]
pub struct GraphQL<E> {
    executor: E,
}

impl<E> GraphQL<E> {
    /// Create a GraphQL handler.
    pub fn new(executor: E) -> Self {
        Self { executor }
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
        let request = read(req.map(Body::new));
        Box::pin(async move {
            Ok(match request.await {
                Ok(Operation::Batch(request)) => {
                    GraphQLResponse(executor.execute_batch(request).await).into_response()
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
}

fn read(req: HttpRequest<Body>) -> BoxFuture<'static, Result<Operation, HttpResponse<Body>>> {
    Box::pin(async move {
        let is_accept_multipart_mixed = req
            .headers()
            .get("accept")
            .and_then(|value| value.to_str().ok())
            .map(is_accept_multipart_mixed)
            .unwrap_or_default();

        let request = read_batch(req).await.and_then(|request| {
            Ok(if is_accept_multipart_mixed {
                Operation::MultipartMixed(request.into_single()?)
            } else {
                Operation::Batch(request)
            })
        });
        request.map_err(|err| GraphQLRejection(err).into_response())
    })
}

fn multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse<Body> {
    let parts =
        create_multipart_mixed_stream(responses, TokioTimer::default(), Duration::from_secs(30));
    HttpResponse::builder()
        .header("content-type", "multipart/mixed; boundary=graphql")
        .body(Body::from_stream(parts.map(Ok::<_, std::io::Error>)))
        .expect("BUG: invalid response")
}
