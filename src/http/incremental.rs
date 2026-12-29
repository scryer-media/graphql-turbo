// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What `@defer` and `@stream` leave for later, in the parts of one HTTP response.

use std::task::{Context, Poll, ready};

use bytes::Bytes;
use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use http::{
    HeaderValue,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};

use super::{
    HttpResponse, ResponseBody,
    exchange::whole,
    multipart_subscribe::{Frame, framed},
};
use crate::{AnyExecutor, CacheControl, ErrorCode, Executor, Request, Response, ServerError};

/// JSON has no line that begins with this boundary.
const CONTENT_TYPE_OF_PARTS: &str = "multipart/mixed; boundary=\"-\"";

static PARTS: Frame = Frame {
    // Clients look for the end of the line before a boundary, also before the first one.
    first: Bytes::from_static(b"\r\n---"),
    boundary: Bytes::from_static(b"\r\n---"),
    header: Bytes::from_static(b"\r\nContent-Type: application/json; charset=utf-8\r\n\r\n"),
};

/// The responses to a request whose client takes more than one.
fn in_parts(mut request: Request, executor: &AnyExecutor) -> BoxStream<'static, Response> {
    request.single_response = false;
    executor.execute_stream(request, None)
}

/// Whether there is another response after this one. `None` if it says nothing of parts, and
/// then it is the only one.
fn has_next(response: &Response) -> Option<bool> {
    response.delivery.as_ref().map(|delivery| delivery.has_next)
}

/// Executes a request up to its first response. One that is the only one is sent as it is to
/// any other client, and so is what refuses the request, with its status.
pub(super) async fn answer(
    mut request: Request,
    executor: AnyExecutor,
) -> HttpResponse<ResponseBody> {
    let format = request.response_format;
    let condition = std::mem::take(&mut request.condition);
    let mut responses = in_parts(request, &executor);
    let Some(mut first) = responses.next().await else {
        // Only an executor of a program does this.
        let error = ServerError::coded(
            ErrorCode::InternalServerError,
            "The request has no response.",
            None,
        );
        return whole(
            Response::from_request_errors(vec![error])
                .format(format)
                .into(),
        );
    };
    if has_next(&first).is_none() {
        first.condition = condition;
        return whole(first.into());
    }

    // Nobody knows yet whether there are errors in what comes later, and a cache could keep
    // a body that is cut off.
    first.cache_control.max_age = CacheControl::NO_STORE;
    let mut headers = first.take_headers_beside_body();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static(CONTENT_TYPE_OF_PARTS),
    );

    let mut parts = Parts {
        first: Some(first),
        rest: Some(responses),
    };
    let bodies = stream::poll_fn(move |cx| parts.poll(cx));
    let mut response = HttpResponse::new(ResponseBody::Stream(framed(bodies, &PARTS)));
    *response.headers_mut() = headers;
    response
}

/// The responses that were not sent yet.
struct Parts {
    first: Option<Response>,
    /// Nothing after the last one, so that the end of the body does not wait for what an
    /// extension still does.
    rest: Option<BoxStream<'static, Response>>,
}

impl Parts {
    /// The body of the next part. Only this makes the operation go on.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        let next = match (self.first.take(), &mut self.rest) {
            (Some(first), _) => Some(first),
            (None, Some(rest)) => ready!(rest.poll_next_unpin(cx)),
            (None, None) => None,
        };
        if next.as_ref().and_then(has_next) != Some(true) {
            self.rest = None;
        }
        Poll::Ready(next.map(|response| Bytes::from(response.into_json_text())))
    }
}
