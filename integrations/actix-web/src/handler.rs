use std::{sync::Arc, time::Duration};

use actix_http::StatusCode;
use actix_web::{Handler, HttpRequest, HttpResponse, Responder};
use futures_util::{
    FutureExt, StreamExt,
    future::{self, LocalBoxFuture},
    stream::{self, BoxStream},
};
use graphql_turbo::{
    AnyExecutor, Data, Executor, Response,
    http::{create_multipart_mixed_stream, is_accept_multipart_mixed},
    runtime::TokioTimer,
};

use crate::{GraphQLRequest, GraphQLResponse};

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
    /// It is called once the body has been read. For what takes longer, like to
    /// look up a session, let a middleware do that and put the result into the
    /// extensions of the request.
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

impl Handler<(HttpRequest, GraphQLRequest)> for GraphQL {
    type Output = HttpResponse;
    type Future = LocalBoxFuture<'static, Self::Output>;

    fn call(&self, (http_req, mut graphql_req): (HttpRequest, GraphQLRequest)) -> Self::Future {
        let executor = self.executor.clone();
        if let Some(set) = &self.request_data {
            set(&http_req, &mut graphql_req.0.data);
        }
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
