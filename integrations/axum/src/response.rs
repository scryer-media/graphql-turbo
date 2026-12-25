use std::borrow::Cow;

use axum::{
    body::Body,
    http,
    http::HeaderValue,
    response::{IntoResponse, Response},
};
use graphql_turbo::BatchResponse;

/// Responder for a GraphQL response.
///
/// This contains a batch response, but since regular responses are a type of
/// batch response it works for both. The status and the content type are those that
/// the response has.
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
        let mut response = self.0;
        let is_ok = response.is_ok();
        let cache_control = response.cache_control_header();
        let headers = match &mut response {
            BatchResponse::Single(response) => std::mem::take(&mut response.http_headers),
            batch => batch.http_headers(),
        };
        let status = response.http_status();
        let content_type = response.content_type();
        let mut resp = Response::new(Body::from(response.into_json_text()));
        *resp.status_mut() = status;
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static(content_type),
        );
        if let Some(cache_control) = cache_control
            && let Ok(value) = match cache_control {
                Cow::Borrowed(value) => Ok(HeaderValue::from_static(value)),
                Cow::Owned(value) => HeaderValue::try_from(value),
            }
        {
            resp.headers_mut()
                .insert(http::header::CACHE_CONTROL, value);
            if is_ok {
                // A cache is not to give it to a client that wants another type.
                resp.headers_mut()
                    .insert(http::header::VARY, HeaderValue::from_static("accept"));
            }
        }

        resp.headers_mut().extend(headers);
        resp
    }
}
