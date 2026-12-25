use std::marker::PhantomData;

use axum::{
    extract::{FromRequest, Request},
    http::{self, Method},
    response::IntoResponse,
};
use graphql_turbo::{
    BatchRequest, ParseRequestError,
    futures_util::{TryStreamExt, future::BoxFuture},
    http::{MultipartOptions, parse_query_string, receive_batch_body},
};

/// Extractor for GraphQL request.
pub struct GraphQLRequest<R = rejection::GraphQLRejection>(
    pub graphql_turbo::Request,
    PhantomData<R>,
);

impl<R> GraphQLRequest<R> {
    /// Unwraps the value to `graphql_turbo::Request`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::Request {
        self.0
    }
}

/// Rejection response types.
pub mod rejection {
    use axum::{
        http::StatusCode,
        response::{IntoResponse, Response},
    };
    use graphql_turbo::ParseRequestError;

    /// Rejection used for [`GraphQLRequest`](GraphQLRequest).
    pub struct GraphQLRejection(pub ParseRequestError);

    impl IntoResponse for GraphQLRejection {
        fn into_response(self) -> Response {
            let status = match self.0 {
                ParseRequestError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
                ParseRequestError::UnsupportedMultipart => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, self.0.to_string()).into_response()
        }
    }

    impl From<ParseRequestError> for GraphQLRejection {
        fn from(err: ParseRequestError) -> Self {
            GraphQLRejection(err)
        }
    }
}

impl<S, R> FromRequest<S> for GraphQLRequest<R>
where
    S: Send + Sync,
    R: IntoResponse + From<ParseRequestError>,
{
    type Rejection = R;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(GraphQLRequest(
            read_batch(req).await?.into_single()?,
            PhantomData,
        ))
    }
}

/// Extractor for GraphQL batch request.
pub struct GraphQLBatchRequest<R = rejection::GraphQLRejection>(pub BatchRequest, PhantomData<R>);

impl<R> GraphQLBatchRequest<R> {
    /// Unwraps the value to `graphql_turbo::BatchRequest`.
    #[must_use]
    pub fn into_inner(self) -> graphql_turbo::BatchRequest {
        self.0
    }
}

impl<S, R> FromRequest<S> for GraphQLBatchRequest<R>
where
    S: Send + Sync,
    R: IntoResponse + From<ParseRequestError>,
{
    type Rejection = R;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(read_batch(req).await?, PhantomData))
    }
}

pub(crate) fn read_batch(
    req: Request,
) -> BoxFuture<'static, Result<BatchRequest, ParseRequestError>> {
    Box::pin(async move {
        if req.method() == Method::GET {
            parse_query_string(req.uri().query().unwrap_or_default()).map(BatchRequest::Single)
        } else {
            let content_type = req
                .headers()
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string);
            let body_stream = req
                .into_body()
                .into_data_stream()
                .map_err(|err| std::io::Error::other(err.to_string()));
            receive_batch_body(
                content_type,
                body_stream.into_async_read(),
                MultipartOptions::default(),
            )
            .await
        }
    })
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use graphql_turbo::futures_util::FutureExt;

    use super::*;

    #[test]
    fn test_rejections() {
        for (request, status, message) in [
            (
                Request::get("/?variables=%7Bhunter2"),
                400,
                "Invalid request: the parameter `variables` is invalid: ",
            ),
            (Request::post("/"), 400, "Invalid request: "),
        ] {
            let request = request.body(Body::from("{hunter2")).unwrap();
            let extracted = <GraphQLRequest>::from_request(request, &()).now_or_never();
            let response = extracted.unwrap().err().unwrap().into_response();
            assert_eq!(response.status(), status);
            let body = to_bytes(response.into_body(), usize::MAX).now_or_never();
            let body = String::from_utf8(body.unwrap().unwrap().to_vec()).unwrap();
            assert!(body.starts_with(message), "{body}");
            for wrong in ["hunter2", "InvalidRequest", "{"] {
                assert!(!body.contains(wrong), "{body}");
            }
        }

        for (err, status) in [
            (ParseRequestError::PayloadTooLarge, 413),
            (ParseRequestError::UnsupportedMultipart, 415),
        ] {
            let response = rejection::GraphQLRejection(err).into_response();
            assert_eq!(response.status(), status);
        }
    }
}
