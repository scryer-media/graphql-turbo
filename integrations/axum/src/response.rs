use axum::{
    body::Body,
    http,
    http::HeaderValue,
    response::{IntoResponse, Response},
};

/// Responder for a GraphQL response.
///
/// This contains a batch response, but since regular responses are a type of
/// batch response it works for both.
pub struct GraphQLResponse(pub graphql_turbo::BatchResponse);

impl From<graphql_turbo::Response> for GraphQLResponse {
    fn from(resp: graphql_turbo::Response) -> Self {
        Self(resp.into())
    }
}

impl From<graphql_turbo::BatchResponse> for GraphQLResponse {
    fn from(resp: graphql_turbo::BatchResponse) -> Self {
        Self(resp)
    }
}

impl IntoResponse for GraphQLResponse {
    fn into_response(self) -> Response {
        let cache_control = self.0.is_ok().then(|| self.0.cache_control().value());
        let headers = self.0.http_headers();
        let status = self.0.http_status();
        let mut resp = Response::new(Body::from(self.0.into_json_text()));
        *resp.status_mut() = status;
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/graphql-response+json"),
        );
        if let Some(Some(cache_control)) = cache_control
            && let Ok(value) = HeaderValue::from_str(&cache_control)
        {
            resp.headers_mut()
                .insert(http::header::CACHE_CONTROL, value);
        }

        resp.headers_mut().extend(headers);
        resp
    }
}
