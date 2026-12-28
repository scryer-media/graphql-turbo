// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    convert::Infallible,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    BoxError,
    body::{Body, HttpBody},
    http::{
        HeaderMap, HeaderValue, Request as HttpRequest, Response as HttpResponse, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, VARY},
        request::Parts,
    },
    response::IntoResponse,
};
use bytes::Bytes;
use futures_util::{
    StreamExt,
    future::{self, BoxFuture},
    stream::{self, BoxStream},
};
use graphql_turbo::{
    AnyExecutor, BatchRequest, Data, Executor, Response,
    http::{
        RequestOptions, RequestRefusal, accepts_multipart_mixed, create_multipart_mixed_stream,
    },
    runtime::TokioTimer,
};
use tower_service::Service;

use crate::{
    GraphQLResponse,
    extract::{self, Incoming, RequestData, rejection::GraphQLRejection},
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
        // If the client takes the responses as the parts of a `multipart/mixed`
        // body.
        let (parts, body) = req.into_parts();
        let accept = parts.headers.get_all("accept").into_iter();
        let mixed = accepts_multipart_mixed(accept.filter_map(|value| value.to_str().ok()));
        let mut options = match &self.options {
            Some(options) => RequestOptions::clone(options),
            None => extract::options(&parts.extensions),
        };
        options.allow_batch &= !mixed;
        let incoming = Incoming::new(&parts, body, options);
        let executor = self.executor.clone();
        let request_data = self.request_data.clone().map(|set| (set, Box::new(parts)));
        Box::pin(async move {
            Ok(
                match respond(incoming, mixed, executor, request_data).await {
                    Ok(response) => response,
                    Err(refusal) => GraphQLRejection(refusal).into_response(),
                },
            )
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

async fn respond(
    incoming: Result<Incoming, RequestRefusal>,
    mixed: bool,
    executor: AnyExecutor,
    request_data: Option<(RequestData, Box<Parts>)>,
) -> Result<HttpResponse<Body>, RequestRefusal> {
    let mut request = incoming?.read().await?;
    if let Some((set, parts)) = request_data {
        for request in request.iter_mut() {
            set(&parts, &mut request.data);
        }
    }
    if mixed {
        let request = extract::single(request)?;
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
    Ok(GraphQLResponse(response).into_response())
}

/// The answer has the headers that the same response has as JSON.
fn query_multipart_mixed(mut response: Response) -> HttpResponse<Body> {
    if response.http_status() == StatusCode::OK {
        let headers = response.take_headers_beside_body();
        multipart_mixed(stream::once(future::ready(response)).boxed(), headers)
    } else {
        GraphQLResponse(response.into()).into_response()
    }
}

/// The headers are sent before the first response is there. So those that the
/// resolvers set are not among them, nor what the fields say of `Cache-Control`: it
/// is `no-store`, and `Vary` is `accept`.
fn stream_multipart_mixed(responses: BoxStream<'static, Response>) -> HttpResponse<Body> {
    let headers = HeaderMap::from_iter([
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (VARY, HeaderValue::from_static("accept")),
    ]);
    multipart_mixed(responses, headers)
}

fn multipart_mixed(
    responses: BoxStream<'static, Response>,
    mut headers: HeaderMap,
) -> HttpResponse<Body> {
    let parts =
        create_multipart_mixed_stream(responses, TokioTimer::default(), Duration::from_secs(30));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("multipart/mixed; boundary=graphql"),
    );
    let mut response = HttpResponse::new(Body::from_stream(parts.map(Ok::<_, std::io::Error>)));
    *response.headers_mut() = headers;
    response
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use graphql_turbo::{Context, EmptyMutation, EmptySubscription, Object, Schema};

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

        async fn shares(&self, ctx: &Context<'_>) -> i32 {
            ctx.insert_http_header("cache-control", "public, max-age=60");
            1
        }

        #[graphql(cache_control(max_age = 60))]
        async fn sets(&self, ctx: &Context<'_>) -> i32 {
            ctx.append_http_header("set-cookie", "a=1");
            ctx.append_http_header("set-cookie", "b=2");
            ctx.insert_http_header("vary", "x-tenant");
            ctx.insert_http_header("content-length", "1");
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

    const MIXED: &str = r#"multipart/mixed;boundary="graphql";subscriptionSpec="1.0""#;

    fn values(response: &HttpResponse<Body>, name: &str) -> Vec<String> {
        let values = response.headers().get_all(name).into_iter();
        values
            .map(|value| value.to_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn parts_have_the_headers_of_the_json() {
        type Values = &'static [&'static str];
        let none: Values = &[];
        for (query, cache_control, vary, cookies) in [
            ("%7Bcached%7D", &["max-age=60"][..], &["accept"][..], none),
            ("%7Bvalue%7D", &["no-store"], &["accept"], none),
            ("%7Bfails%7D", &["no-store"], &["accept"], none),
            ("%7Bshares%20fails%7D", &["no-store"], &["accept"], none),
            (
                "%7Bsets%7D",
                &["max-age=60"],
                &["x-tenant", "accept"],
                &["a=1", "b=2"],
            ),
        ] {
            for accept in ["application/json", MIXED] {
                let response = call(accept, query);
                assert_eq!(response.status(), 200);
                assert_eq!(values(&response, "cache-control"), cache_control, "{query}");
                assert_eq!(values(&response, "vary"), vary, "{query} {accept}");
                assert_eq!(values(&response, "set-cookie"), cookies, "{query}");
            }
            let mixed = call(MIXED, query);
            let content_type = values(&mixed, "content-type");
            assert_eq!(content_type, ["multipart/mixed; boundary=graphql"]);
            assert_eq!(values(&mixed, "content-length"), none);
        }
    }

    #[test]
    fn the_headers_accept_count_together() {
        let less = format!("{MIXED};q=0.1");
        for (accept, content_type) in [
            (
                ["application/json", &less],
                "application/json; charset=utf-8",
            ),
            (
                [&less, "application/json"],
                "application/json; charset=utf-8",
            ),
            (["text/html", MIXED], "multipart/mixed; boundary=graphql"),
            (
                ["application/json;q=0.05", &less],
                "multipart/mixed; boundary=graphql",
            ),
            (
                ["application/graphql-response+json", &less],
                "application/graphql-response+json; charset=utf-8",
            ),
            (
                ["application/graphql-response+json;q=0", &less],
                "multipart/mixed; boundary=graphql",
            ),
        ] {
            let schema = Schema::new(Query, Mutation, EmptySubscription).unwrap();
            let request = HttpRequest::post("/")
                .header("content-type", "application/json")
                .header("accept", accept[0])
                .header("accept", accept[1])
                .body(Body::from(r#"{"query":"{ value }"}"#))
                .unwrap();
            let response = GraphQL::new(schema).call(request).now_or_never();
            let response = response.unwrap().unwrap();
            assert_eq!(values(&response, "content-type"), [content_type]);
        }
        assert_eq!(call(&format!("{MIXED};q=0"), "%7Bvalue%7D").status(), 406);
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
                ("POST", SENT, "{", 400, Some("INVALID_JSON")),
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
            (SENT, "{", 400, "INVALID_JSON"),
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
