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
    AnyExecutor, BatchRequest, Executor, Request, Response,
    http::{
        RequestOptions, RequestRefusal, create_multipart_mixed_stream, is_accept_multipart_mixed,
    },
    runtime::TokioTimer,
};
use tower_service::Service;

use crate::{
    GraphQLResponse,
    extract::{self, read_batch, rejection::GraphQLRejection},
};

/// A GraphQL service.
#[derive(Clone)]
pub struct GraphQL {
    executor: AnyExecutor,
    options: Option<RequestOptions>,
}

impl GraphQL {
    /// Create a GraphQL handler.
    pub fn new(executor: impl Executor) -> Self {
        Self {
            executor: executor.into_any(),
            options: None,
        }
    }

    /// Set what is accepted as a request. By default this comes from the layer
    /// [`GraphQLOptions`](crate::GraphQLOptions), if there is one.
    #[must_use]
    pub fn options(self, options: RequestOptions) -> Self {
        Self {
            options: Some(options),
            ..self
        }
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
        serve(
            req.map(Body::new),
            self.executor.clone(),
            self.options.clone(),
        )
    }
}

fn serve(
    req: HttpRequest<Body>,
    executor: AnyExecutor,
    options: Option<RequestOptions>,
) -> BoxFuture<'static, Result<HttpResponse<Body>, Infallible>> {
    Box::pin(async move {
        Ok(match read(req, options).await {
            Ok(Operation::Batch(request)) => {
                GraphQLResponse(executor.execute_batch(request).await).into_response()
            }
            Ok(Operation::QueryMultipartMixed(request)) => {
                query_multipart_mixed(executor.execute(request).await)
            }
            Ok(Operation::MultipartMixed(request)) => {
                multipart_mixed(executor.execute_stream(request, None))
            }
            Err(refusal) => GraphQLRejection(refusal).into_response(),
        })
    })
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
) -> BoxFuture<'static, Result<Operation, RequestRefusal>> {
    Box::pin(async move {
        let is_accept_multipart_mixed = req
            .headers()
            .get_all("accept")
            .into_iter()
            .filter_map(|value| value.to_str().ok())
            .any(is_accept_multipart_mixed);

        let mut options = options.unwrap_or_else(|| extract::options(&req));
        options.allow_batch &= !is_accept_multipart_mixed;
        read_batch(req, options).await.and_then(|request| {
            Ok(if is_accept_multipart_mixed {
                let request = extract::single(request)?;
                if request.queries_only {
                    Operation::QueryMultipartMixed(request)
                } else {
                    Operation::MultipartMixed(request)
                }
            } else {
                Operation::Batch(request)
            })
        })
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
        async fn value(&self, a: Option<i32>) -> i32 {
            a.unwrap_or(1)
        }

        #[graphql(cache_control(max_age = 60))]
        async fn cached(&self) -> i32 {
            1
        }

        async fn fails(&self) -> graphql_turbo::Result<Option<i32>> {
            Err("no".into())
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
        let schema = Schema::new(Query, Mutation, EmptySubscription).unwrap();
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
        for (accept, content_type) in [
            ("application/json", "application/json; charset=utf-8"),
            (
                r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#,
                "application/graphql-response+json; charset=utf-8",
            ),
        ] {
            assert_eq!(call(accept, "%7Bvalue%7D").status(), 200);
            let refused = call(accept, "mutation%7Bchange%7D");
            assert_eq!(refused.status(), 405);
            assert_eq!(refused.headers()["allow"], "POST");
            assert_eq!(refused.headers()["content-type"], content_type);
        }
    }

    /// Calls the service and returns the status, the content type, whether there
    /// is `data` and the code of the first error.
    fn exchange(
        options: &[RequestOptions],
        accept: Option<&str>,
        method: &str,
        content_type: &str,
        body: &'static str,
    ) -> (u16, String, bool, Option<String>) {
        let mut request = HttpRequest::builder()
            .method(method)
            .uri("/")
            .header("content-type", content_type);
        if let Some(accept) = accept {
            request = request.header("accept", accept);
        }
        let mut service = GraphQL::new(Schema::new(Query, Mutation, EmptySubscription).unwrap());
        if let [options] = options {
            service = service.options(options.clone());
        }
        let response = service
            .call(request.body(Body::from(body)).unwrap())
            .now_or_never()
            .unwrap()
            .unwrap();
        let status = response.status().as_u16();
        let content_type = response.headers()["content-type"].to_str().unwrap();
        let content_type = content_type.to_string();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX);
        let body = body.now_or_never().unwrap().unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        let code = body
            .split_once(r#""code":""#)
            .and_then(|(_, code)| code.split_once('"'))
            .map(|(code, _)| code.to_string());
        (status, content_type, body.contains(r#""data":"#), code)
    }

    #[test]
    fn a_response_varies_with_accept() {
        let cached = call("application/json", "%7Bcached%7D");
        assert_eq!(cached.headers()["cache-control"], "max-age=60");
        assert_eq!(cached.headers()["vary"], "accept");
        let other = call("application/json", "%7Bvalue%7D");
        assert_eq!(other.headers()["cache-control"], "no-store");
    }

    #[test]
    fn status_and_type_follow_accept() {
        const NEW: &str = "application/graphql-response+json; charset=utf-8";
        const OLD: &str = "application/json; charset=utf-8";
        const SENT: &str = "application/json";
        // The type of a response with data, and of an error.
        for (accept, data_type, error_type) in [
            (Some("application/graphql-response+json"), NEW, NEW),
            (
                Some("application/graphql-response+json, application/json;q=0.9"),
                NEW,
                NEW,
            ),
            (Some("application/json"), OLD, OLD),
            (
                Some("application/json, application/graphql-response+json;q=0.9"),
                OLD,
                NEW,
            ),
            (Some("*/*"), OLD, NEW),
            (None, OLD, NEW),
        ] {
            for (method, sent, body, status, code) in [
                ("POST", SENT, r#"{"query":"{ value }"}"#, 200, None),
                (
                    "POST",
                    SENT,
                    r#"{"query":"{ value }","more":[{}]}"#,
                    200,
                    None,
                ),
                ("POST", SENT, r#"{"query":"{ fails }"}"#, 200, None),
                (
                    "POST",
                    SENT,
                    r#"{"query":"{"}"#,
                    400,
                    Some("GRAPHQL_PARSE_FAILED"),
                ),
                (
                    "POST",
                    SENT,
                    r#"{"query":"{ no }"}"#,
                    422,
                    Some("GRAPHQL_VALIDATION_FAILED"),
                ),
                (
                    "POST",
                    SENT,
                    r#"{"query":"query($a:Int!){ value(a:$a) }"}"#,
                    422,
                    Some("BAD_USER_INPUT"),
                ),
                (
                    "POST",
                    SENT,
                    r#"{"query":"{ value }","operationName":"A"}"#,
                    422,
                    Some("OPERATION_RESOLUTION_FAILURE"),
                ),
                ("POST", SENT, "{", 400, Some("BAD_REQUEST")),
                ("POST", SENT, "{}", 422, Some("BAD_REQUEST")),
                ("POST", SENT, r#"{"query":1}"#, 422, Some("BAD_REQUEST")),
                ("POST", SENT, "[]", 422, Some("BAD_REQUEST")),
                ("PUT", SENT, "{}", 405, Some("METHOD_NOT_ALLOWED")),
                (
                    "POST",
                    "text/plain",
                    "{}",
                    415,
                    Some("UNSUPPORTED_MEDIA_TYPE"),
                ),
            ] {
                let content_type = if code.is_none() {
                    data_type
                } else {
                    error_type
                };
                assert_eq!(
                    exchange(&[], accept, method, sent, body),
                    (
                        status,
                        content_type.to_string(),
                        code.is_none(),
                        code.map(ToString::to_string)
                    ),
                    "{accept:?} {method} {body}"
                );
            }
        }
        assert_eq!(
            exchange(
                &[],
                Some("text/html"),
                "POST",
                SENT,
                r#"{"query":"{ value }"}"#
            ),
            (
                406,
                NEW.to_string(),
                false,
                Some("NOT_ACCEPTABLE".to_string())
            )
        );
    }

    #[test]
    fn a_server_can_keep_the_old_status() {
        const SENT: &str = "application/json";
        let options = [RequestOptions::default()
            .legacy_status(true)
            .max_batch_size(1)];
        for (accept, body, status, code) in [
            ("*/*", r#"{"query":"{"}"#, 200, "GRAPHQL_PARSE_FAILED"),
            (
                SENT,
                r#"{"query":"{ no }"}"#,
                200,
                "GRAPHQL_VALIDATION_FAILED",
            ),
            // These are no GraphQL requests.
            (SENT, "{", 400, "BAD_REQUEST"),
            (SENT, "{}", 422, "BAD_REQUEST"),
            (
                SENT,
                r#"[{"query":"{ value }"},{"query":"{ value }"}]"#,
                422,
                "BATCH_TOO_LARGE",
            ),
        ] {
            assert_eq!(
                exchange(&options, Some(accept), "POST", SENT, body),
                (
                    status,
                    "application/json; charset=utf-8".to_string(),
                    false,
                    Some(code.to_string())
                ),
                "{body}"
            );
        }
        // The client knows the newer type.
        let new = "application/graphql-response+json";
        let (status, ..) = exchange(&options, Some(new), "POST", SENT, r#"{"query":"{"}"#);
        assert_eq!(status, 400);
        // Each request of a list has its own outcome.
        let list = r#"[{"query":"{ no }"}]"#;
        let (status, content_type, ..) = exchange(&[], Some("*/*"), "POST", SENT, list);
        assert_eq!(
            (status, content_type.as_str()),
            (200, "application/json; charset=utf-8")
        );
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
