use std::time::Duration;

use actix_http::StatusCode;
use actix_web::{Handler, HttpRequest, HttpResponse, Responder};
use futures_util::{
    FutureExt, StreamExt,
    future::{self, LocalBoxFuture},
    stream::{self, BoxStream},
};
use graphql_turbo::{
    AnyExecutor, Executor, Response,
    http::{create_multipart_mixed_stream, is_accept_multipart_mixed},
    runtime::TokioTimer,
};

use crate::{GraphQLRequest, GraphQLResponse};

/// A GraphQL handler.
#[derive(Clone)]
pub struct GraphQL {
    executor: AnyExecutor,
}

impl GraphQL {
    /// Create a GraphQL handler.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
        }
    }
}

impl Handler<(HttpRequest, GraphQLRequest)> for GraphQL {
    type Output = HttpResponse;
    type Future = LocalBoxFuture<'static, Self::Output>;

    fn call(&self, (http_req, graphql_req): (HttpRequest, GraphQLRequest)) -> Self::Future {
        let executor = self.executor.clone();
        async move {
            let mixed = accepts_multipart_mixed(&http_req);
            if mixed && !graphql_req.0.queries_only {
                multipart_mixed(executor.execute_stream(graphql_req.0, None))
            } else {
                respond(executor.execute(graphql_req.0).await, mixed, &http_req)
            }
        }
        .boxed_local()
    }
}

fn accepts_multipart_mixed(req: &HttpRequest) -> bool {
    req.headers()
        .get_all("accept")
        .filter_map(|value| value.to_str().ok())
        .any(is_accept_multipart_mixed)
}

fn respond(response: Response, mixed: bool, req: &HttpRequest) -> HttpResponse {
    if mixed && response.http_status().is_success() {
        multipart_mixed(stream::once(future::ready(response)).boxed())
    } else {
        GraphQLResponse(response.into()).respond_to(req)
    }
}

fn multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse {
    let parts =
        create_multipart_mixed_stream(responses, TokioTimer::default(), Duration::from_secs(30));
    HttpResponse::build(StatusCode::OK)
        .insert_header(("content-type", "multipart/mixed; boundary=graphql"))
        .streaming(parts.map(Ok::<_, actix_web::Error>))
}
