// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What `@defer` and `@stream` leave for later, in the parts of one HTTP response.

use std::{
    collections::BTreeSet,
    future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};

use bytes::Bytes;
use futures_util::{StreamExt, stream, task::AtomicWaker};
use http::{
    HeaderValue,
    header::{CACHE_CONTROL, CONTENT_TYPE},
};

use super::{
    HttpResponse, ResponseBody,
    exchange::{as_events, whole},
    multipart_response::{InParts, Stopping},
    multipart_subscribe::{Format, Frame, Parts, shutting_down},
};
use crate::{
    AnyExecutor, CacheControl, ErrorCode, Executor, Request, Response, ServerError,
    delivery::{CompletedPart, Delivery, PartId},
};

/// JSON has no line that begins with this boundary.
const CONTENT_TYPE_OF_PARTS: &str = "multipart/mixed; boundary=\"-\"";

pub(super) static PARTS: Frame = Frame {
    // Clients look for the end of the line before a boundary, also before the first one.
    first: Bytes::from_static(b"\r\n---"),
    boundary: Bytes::from_static(b"\r\n---"),
    header: Bytes::from_static(b"\r\nContent-Type: application/json; charset=utf-8\r\n\r\n"),
};

/// The parts that the client was told of and that are not completed, by their numbers.
#[derive(Default)]
pub(super) struct Unfinished(BTreeSet<u32>);

impl Unfinished {
    pub(super) fn note(&mut self, response: &Response) {
        let Some(delivery) = response.delivery() else {
            return;
        };
        self.0
            .extend(delivery.pending.iter().map(|part| part.id.number()));
        for part in &delivery.completed {
            self.0.remove(&part.id.number());
        }
    }

    /// The last response, in which all of them are completed with this error.
    pub(super) fn fail(&mut self, error: &ServerError) -> Response {
        let parts = std::mem::take(&mut self.0).into_iter();
        let mut delivery = Delivery::default();
        delivery.completed.extend(parts.map(|number| {
            let mut part = CompletedPart::new(PartId::new(number));
            part.errors.push(error.clone());
            part
        }));
        Response::from_delivery(delivery, false)
    }
}

/// Hears that a request is a subscription, which is known only once its document is there. The
/// events have a form of their own, and the headers do not wait for the first one.
#[derive(Debug, Default)]
pub(crate) struct Subscribed {
    is_one: AtomicBool,
    /// The one that sends the headers.
    task: AtomicWaker,
}

impl Subscribed {
    /// Says that it is one.
    pub(crate) fn tell(&self) {
        self.is_one.store(true, Ordering::Release);
        self.task.wake();
    }
}

/// Executes a request up to its first response. One that is the only one is sent as it is to
/// any other client, and so is what refuses the request, with its status. The events of a
/// subscription have the protocol for them if the client accepts it, and otherwise it is
/// refused.
///
/// A server that stops waits for the operation as for a subscription. It leaves nothing for
/// later in what comes after that, and refuses subscriptions.
pub(super) async fn answer(
    mut request: Request,
    accepts_events: bool,
    executor: AnyExecutor,
    in_parts: InParts,
) -> HttpResponse<ResponseBody> {
    let (mut watch, mut is_stopping) = match in_parts.watch() {
        Ok(watch) => (watch, false),
        Err(Stopping) => (None, true),
    };
    let subscribed = (accepts_events || is_stopping).then(Arc::<Subscribed>::default);
    request.subscribed.clone_from(&subscribed);
    let format = request.response_format;
    let condition = std::mem::take(&mut request.condition);
    if is_stopping {
        request.take_one_response();
    } else {
        request = request.accept_parts();
    }
    let responses = executor.execute_stream(request, None);
    let mut responses = responses.fuse();
    // The first response, and whether it is of a subscription, for which it can be missing yet.
    let (first, is_event) = future::poll_fn(|cx| {
        if let Some(subscribed) = &subscribed {
            subscribed.task.register(cx.waker());
        }
        if let Some(stop) = &mut watch
            && stop.poll_over(cx).is_ready()
        {
            // The server itself waits for the head of a response, as it does for a whole one.
            watch = None;
            is_stopping = true;
        }
        let first = responses.poll_next_unpin(cx);
        let is_event = subscribed
            .as_ref()
            .is_some_and(|it| it.is_one.load(Ordering::Acquire));
        match first {
            Poll::Ready(first) => Poll::Ready((first, is_event)),
            Poll::Pending if is_event => Poll::Ready((None, true)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await;
    if is_event {
        if is_stopping {
            return whole(shutting_down(format).into());
        }
        let responses = stream::iter(first).chain(responses).boxed();
        return as_events(responses, watch, in_parts);
    }
    let Some(mut first) = first else {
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
    if first.delivery().is_none() {
        first.set_condition(condition);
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

    let format = Format::Incremental(Unfinished::default());
    let mut parts = Parts::new(responses.into_inner(), format, in_parts.heartbeat());
    parts.begin_with(first);
    if is_stopping {
        drop(parts.stop());
    }
    let mut response = HttpResponse::new(in_parts.body(parts, watch));
    *response.headers_mut() = headers;
    response
}
