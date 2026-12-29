// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    collections::VecDeque,
    pin::Pin,
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream::BoxStream};

#[cfg(feature = "incremental-delivery")]
use super::incremental::{PARTS, Unfinished};
use super::{ResponseFormat, accept::Wanted, interval::Interval, shutdown::SHUTTING_DOWN};
use crate::{ErrorCode, Response, ServerError};

/// The content type of the whole response, with the boundary that is before each part.
pub(super) const MIXED_CONTENT_TYPE: &str = "multipart/mixed; boundary=graphql";

/// What there is around the parts of a body.
pub(super) struct Frame {
    /// What the body begins with.
    pub(super) first: Bytes,
    /// The boundary after a part. A client takes a part as whole once it has read this.
    pub(super) boundary: Bytes,
    /// What goes on from a boundary to the text of the next part.
    pub(super) header: Bytes,
}

static EVENTS: Frame = Frame {
    first: Bytes::from_static(b"--graphql"),
    boundary: Bytes::from_static(b"\r\n--graphql"),
    header: Bytes::from_static(b"\r\nContent-Type: application/json\r\n\r\n"),
};
/// What makes a boundary the last one.
static END: Bytes = Bytes::from_static(b"--\r\n");
static HEARTBEAT: Bytes = Bytes::from_static(b"{}");

/// What form the responses have as the parts of a body.
pub(super) enum Format {
    /// The protocol for subscriptions.
    Events,
    /// That of what `@defer` and `@stream` leave for later.
    #[cfg(feature = "incremental-delivery")]
    Incremental(Unfinished),
}

impl Format {
    fn frame(&self) -> &'static Frame {
        match self {
            Self::Events => &EVENTS,
            #[cfg(feature = "incremental-delivery")]
            Self::Incremental(_) => &PARTS,
        }
    }

    /// The body of the part with this response, and whether it is the last.
    fn part(&mut self, response: Response) -> (Bytes, bool) {
        match self {
            Self::Events => {
                // Nothing comes after an error of the transport.
                let is_last = response.is_transport_error();
                (response.into_event_text().into(), is_last)
            }
            #[cfg(feature = "incremental-delivery")]
            Self::Incremental(unfinished) => {
                unfinished.note(&response);
                let is_last = !response.has_next();
                (response.into_json_text().into(), is_last)
            }
        }
    }

    /// The last part of an operation that the server ends.
    fn stopped(&mut self) -> Bytes {
        match self {
            // The parts are the same in each format.
            Self::Events => shutting_down(ResponseFormat::default())
                .into_event_text()
                .into(),
            #[cfg(feature = "incremental-delivery")]
            Self::Incremental(unfinished) => {
                let error = ServerError::coded(ErrorCode::ServerShuttingDown, SHUTTING_DOWN, None);
                unfinished.fail(&error).into_json_text().into()
            }
        }
    }
}

/// The operation whose responses are the parts of a body.
pub(super) struct Operation<'a> {
    format: Format,
    responses: BoxStream<'a, Response>,
    heartbeat: Option<Interval>,
}

impl Operation<'_> {
    /// The body of the next part, and whether it is the last. A response comes first if
    /// there is also a heartbeat.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<(Bytes, bool)>> {
        if let Poll::Ready(response) = self.responses.poll_next_unpin(cx) {
            // It starts again when there is something to wait for.
            if let Some(heartbeat) = &mut self.heartbeat {
                heartbeat.stop();
            }
            return Poll::Ready(response.map(|response| self.format.part(response)));
        }
        let Some(heartbeat) = &mut self.heartbeat else {
            return Poll::Pending;
        };
        heartbeat
            .poll(cx)
            .map(|()| Some((HEARTBEAT.clone(), false)))
    }
}

/// A `multipart/mixed` body, in the pieces that it is sent in.
pub(super) struct Parts<'a> {
    /// Nothing once its last part is among the pieces.
    operation: Option<Operation<'a>>,
    frame: &'static Frame,
    /// What comes before the next part.
    pieces: VecDeque<Bytes>,
    is_started: bool,
}

impl<'a> Parts<'a> {
    pub(super) fn new(
        responses: BoxStream<'a, Response>,
        format: Format,
        heartbeat: Option<Interval>,
    ) -> Self {
        Self {
            frame: format.frame(),
            operation: Some(Operation {
                format,
                responses,
                heartbeat,
            }),
            pieces: VecDeque::with_capacity(5),
            is_started: false,
        }
    }

    pub(super) fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        if let Some(piece) = self.pieces.pop_front() {
            return Poll::Ready(Some(piece));
        }
        let Some(operation) = &mut self.operation else {
            return Poll::Ready(None);
        };
        let part = ready!(operation.poll(cx));
        self.add(part);
        Poll::Ready(self.pieces.pop_front())
    }

    /// Has a response before those that the operation still gives.
    #[cfg(feature = "incremental-delivery")]
    pub(super) fn begin_with(&mut self, response: Response) {
        if let Some(operation) = &mut self.operation {
            let part = operation.format.part(response);
            self.add(Some(part));
        }
    }

    /// The next part of the operation, or its end.
    fn add(&mut self, part: Option<(Bytes, bool)>) {
        let is_last = part.as_ref().is_none_or(|(_, is_last)| *is_last);
        self.push(part.map(|(body, _)| body), is_last);
        if is_last {
            self.operation = None;
        }
    }

    /// Ends the operation with an error, after what is sent of it already. Returns it, as
    /// dropping it can take a while.
    pub(super) fn stop(&mut self) -> Option<Operation<'a>> {
        let mut operation = self.operation.take()?;
        self.push(Some(operation.format.stopped()), true);
        Some(operation)
    }

    fn push(&mut self, body: Option<Bytes>, is_last: bool) {
        if !std::mem::replace(&mut self.is_started, true) {
            self.pieces.push_back(self.frame.first.clone());
        }
        if let Some(body) = body {
            let Frame {
                boundary, header, ..
            } = self.frame;
            self.pieces.extend([header.clone(), body, boundary.clone()]);
        }
        if is_last {
            self.pieces.push_back(END.clone());
        }
    }
}

impl Stream for Parts<'_> {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        Parts::poll_next(&mut self, cx)
    }
}

/// What a client gets of a server that stops.
pub(super) fn shutting_down(format: ResponseFormat) -> Response {
    let error = ServerError::coded(ErrorCode::ServerShuttingDown, SHUTTING_DOWN, None);
    Response::refused_with(error).format(format)
}

/// Whether a client wants the responses as the parts of a `multipart/mixed` body.
///
/// `accept` has the values of the header `Accept`, one for each time that it is
/// there. They count as if they were one value with commas between them. The type is
/// `multipart/mixed; boundary="graphql"; subscriptionSpec="1.0"`.
///
/// The client gets parts if it wants them more than `application/json` and
/// `application/graphql-response+json`, or as much and names them first. A range such
/// as `*/*` gives a weight to the two types of JSON, but is no name, and does not ask
/// for parts. A type with the weight 0 is not accepted, and one with a malformed
/// weight is left out.
pub fn accepts_multipart_mixed<'a>(accept: impl IntoIterator<Item = &'a str>) -> bool {
    let mut wanted = Wanted::default();
    accept.into_iter().for_each(|value| wanted.read(value));
    wanted.wants_events()
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use futures_util::{
        FutureExt,
        future::{pending, ready},
        stream,
    };

    use super::*;
    use crate::{Value, runtime::Timer};

    /// Fires at once the first time, and never again.
    #[derive(Default)]
    struct Once(AtomicBool);

    impl Timer for Once {
        fn delay(&self, _duration: Duration) -> crate::BoxFuture<'static, ()> {
            if self.0.swap(true, Ordering::Relaxed) {
                Box::pin(pending())
            } else {
                Box::pin(ready(()))
            }
        }
    }

    const RESPONSE: &str = "application/graphql-response+json";

    #[test]
    fn the_type_that_is_wanted_most_counts() {
        const MIXED: &str = r#"multipart/mixed; boundary="graphql"; subscriptionSpec="1.0""#;

        for (accept, expected) in [
            (MIXED.to_string(), true),
            (format!("{MIXED}, application/json"), true),
            (format!("application/json, {MIXED}"), false),
            (format!("text/html, not a type, {MIXED}"), true),
            (format!("application/json;q=0.9, {MIXED}"), true),
            (format!("{MIXED}; q=0.5, application/json;q=0.6"), false),
            (format!("{MIXED}; q=0.001"), true),
            // Not accepted.
            (format!("{MIXED};q=0"), false),
            (format!("{MIXED};q=0.000, text/html"), false),
            (format!("{MIXED}, application/json;q=0"), true),
            (format!("{MIXED};q=0.1, application/json;q=0"), true),
            (format!("{MIXED};q=0, application/json;q=0"), false),
            // What is malformed is left out, as for the other types.
            (format!("{MIXED}; q=x, application/json;q=0.6"), false),
            (format!("{MIXED};q=nan"), false),
            (format!("{MIXED};q=inf"), false),
            (format!("{MIXED};q=-1"), false),
            (format!("{MIXED};q=2, application/json;q=0.1"), false),
            (format!("application/json;q=inf, {MIXED};q=0.1"), true),
            (format!("application/json;q=nan, {MIXED};q=0.1"), true),
            // The newer type of JSON has a place as well.
            (format!("{RESPONSE}, {MIXED};q=0.1"), false),
            (format!("{MIXED};q=0.1, {RESPONSE}"), false),
            (format!("{RESPONSE};q=0.1, {MIXED};q=0.2"), true),
            (format!("{RESPONSE}, {MIXED}"), false),
            (format!("{MIXED}, {RESPONSE}"), true),
            (format!("{RESPONSE};q=0, {MIXED};q=0.1"), true),
            (format!("{MIXED};q=0, {RESPONSE};q=0.1"), false),
            (format!("{MIXED}, {RESPONSE}, application/json"), true),
            (
                format!("application/json;q=0.2, {MIXED};q=0.5, {RESPONSE}"),
                false,
            ),
            // A range is for both types of JSON, but parts have to be named.
            (format!("*/*, {MIXED}"), true),
            (format!("*/*, {MIXED};q=0.1"), false),
            (format!("{MIXED};q=0.1, application/*;q=0.2"), false),
            (format!("*/*;q=0.1, {MIXED};q=0.2"), true),
            (
                format!("*/*, application/json;q=0, {RESPONSE};q=0, {MIXED};q=0.1"),
                true,
            ),
            ("*/*".to_string(), false),
            ("multipart/mixed; boundary=graphql".to_string(), false),
            ("text/html; q=0.5".to_string(), false),
        ] {
            assert_eq!(accepts_multipart_mixed([&*accept]), expected, "{accept}");
        }
    }

    /// RFC 9110, section 5.3: a header that is there again goes on with its list.
    #[test]
    fn values_of_the_header_count_together() {
        const MIXED: &str = r#"multipart/mixed; boundary="graphql"; subscriptionSpec="1.0""#;
        let less = format!("{MIXED};q=0.1");
        let not = format!("{MIXED};q=0");

        for (accept, expected) in [
            (&[][..], false),
            (&[MIXED], true),
            (&["text/html", MIXED], true),
            (&["application/json", MIXED], false),
            (&[MIXED, "application/json"], true),
            (&["application/json", &less], false),
            (&["Application/JSON, text/html", &less], false),
            (&[&less, "application/json"], false),
            (&["application/json;q=0.05", &less], true),
            (&["application/json;q=0.5", MIXED], true),
            (&[&not, MIXED], true),
            (&[&not, "text/html"], false),
            (&[RESPONSE, &less], false),
            (&[&less, RESPONSE], false),
            (&[MIXED, RESPONSE], true),
            (&["application/graphql-response+json;q=0", &less], true),
        ] {
            assert_eq!(
                accepts_multipart_mixed(accept.iter().copied()),
                expected,
                "{accept:?}"
            );
            let one = accept.join(", ");
            assert_eq!(accepts_multipart_mixed([&*one]), expected, "{one}");
        }
    }

    /// All that is there without waiting.
    fn body(
        responses: impl Stream<Item = Response> + Send + 'static,
        timer: Once,
    ) -> Parts<'static> {
        let heartbeat = Interval::new(Arc::new(timer), Duration::ZERO);
        Parts::new(responses.boxed(), Format::Events, Some(heartbeat))
    }

    fn sent(output: &mut Parts<'_>) -> String {
        let mut text = Vec::new();
        while let Some(Some(piece)) = output.next().now_or_never() {
            text.extend_from_slice(&piece);
        }
        String::from_utf8(text).unwrap()
    }

    /// A client waits for the boundary after a part before it looks at the part.
    #[test]
    fn a_part_comes_with_the_boundary_after_it() {
        let (sender, input) = futures_channel::mpsc::unbounded();
        let mut output = body(input, Once::default());
        assert_eq!(
            sent(&mut output),
            "--graphql\r\nContent-Type: application/json\r\n\r\n{}\r\n--graphql"
        );

        for value in [1, 2] {
            sender.unbounded_send(Response::new(value)).unwrap();
            assert_eq!(
                sent(&mut output),
                format!(
                    "\r\nContent-Type: application/json\r\n\r\n{{\"payload\":{{\"data\":{value}}}}}\r\n--graphql"
                )
            );
        }

        drop(sender);
        assert_eq!(sent(&mut output), "--\r\n");
        assert_eq!(output.next().now_or_never(), Some(None));
    }

    #[test]
    fn a_body_without_parts() {
        let timer = Once(AtomicBool::new(true));
        let mut output = body(stream::empty(), timer);
        assert_eq!(sent(&mut output), "--graphql--\r\n");
    }

    /// An error of GraphQL is in the payload. One that says that the request was not
    /// taken is of the transport, and there is no payload.
    #[tokio::test]
    async fn the_errors_are_told_apart() {
        let error = || crate::ServerError::new("no", None);
        for (response, expected) in [
            (
                Response::from_errors(vec![error()]),
                r#"{"payload":{"errors":[{"message":"no"}],"data":null}}"#,
            ),
            (
                Response::from_request_errors(vec![error()]),
                r#"{"payload":{"errors":[{"message":"no"}]}}"#,
            ),
            (
                Response::from_request_errors(vec![error()]).extension("a", Value::from(1)),
                r#"{"payload":{"errors":[{"message":"no"}],"extensions":{"a":1}}}"#,
            ),
            (
                Response::new(1).extension("a", Value::from(1)),
                r#"{"payload":{"data":1,"extensions":{"a":1}}}"#,
            ),
            (
                Response::refused_with(error()),
                r#"{"payload":null,"errors":[{"message":"no"}]}"#,
            ),
        ] {
            let is_last = response.is_transport_error();
            let input = stream::iter([response, Response::new(1)]);
            let timer = Once(AtomicBool::new(true));
            let output = body(input, timer);
            let output = output.collect::<Vec<_>>().await.concat();
            let header = "\r\nContent-Type: application/json\r\n\r\n";
            let next = match is_last {
                true => String::new(),
                false => format!("{header}{{\"payload\":{{\"data\":1}}}}\r\n--graphql"),
            };
            assert_eq!(
                String::from_utf8(output).unwrap(),
                format!("--graphql{header}{expected}\r\n--graphql{next}--\r\n")
            );
        }
    }
}
