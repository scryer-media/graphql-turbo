// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    future::{BoxFuture, Either, ready, select},
    stream::{self, BoxStream},
};

use super::accept::Wanted;
use crate::{Response, runtime::Timer};

static PART_HEADER: Bytes =
    Bytes::from_static(b"--graphql\r\nContent-Type: application/json\r\n\r\n");
static EOF: Bytes = Bytes::from_static(b"--graphql--\r\n");
static CRLF: Bytes = Bytes::from_static(b"\r\n");
static HEARTBEAT: Bytes = Bytes::from_static(b"{}");

/// Create a stream for `multipart/mixed` responses.
///
/// Each response is the `payload` of its part, also one with errors and one that is
/// the only one: `{"payload":{"data":{"value":1}}}`. A response that says that the
/// request was not taken, as one of a [`ParseRequestError`](crate::ParseRequestError)
/// does, has the errors beside a `payload` of `null`, and is the last part. A part
/// with `{}` says that the stream is still there.
///
/// Reference: <https://www.apollographql.com/docs/router/executing-operations/subscription-multipart-protocol/>
pub fn create_multipart_mixed_stream<'a, T>(
    input: impl Stream<Item = Response> + Send + Unpin + 'a,
    timer: T,
    heartbeat_interval: Duration,
) -> BoxStream<'a, Bytes>
where
    T: Timer,
{
    mixed_stream(input.boxed(), Box::new(timer), heartbeat_interval)
}

/// What the stream has while it waits for a response.
struct Mixed<'a> {
    input: BoxStream<'a, Response>,
    timer: Box<dyn Timer>,
    /// Made when it is first waited for, as a timer can need its runtime for that.
    heartbeat: Option<BoxFuture<'static, ()>>,
    /// Whether an error of the transport was sent, after which nothing comes.
    is_over: bool,
}

fn mixed_stream<'a>(
    input: BoxStream<'a, Response>,
    timer: Box<dyn Timer>,
    heartbeat_interval: Duration,
) -> BoxStream<'a, Bytes> {
    let mixed = Mixed {
        input,
        timer,
        heartbeat: None,
        is_over: false,
    };
    let parts = stream::unfold(mixed, move |mut mixed| async move {
        if mixed.is_over {
            return None;
        }
        let timer = &mixed.timer;
        let heartbeat = mixed
            .heartbeat
            .get_or_insert_with(|| timer.delay(heartbeat_interval));
        // A response comes first if both are ready.
        let body = match select(mixed.input.next(), heartbeat).await {
            Either::Left((response, _)) => {
                let response = response?;
                mixed.is_over = response.is_transport_error();
                Bytes::from(response.into_event_text())
            }
            Either::Right(_) => {
                mixed.heartbeat = None;
                HEARTBEAT.clone()
            }
        };
        let part = [PART_HEADER.clone(), body, CRLF.clone()];
        Some((stream::iter(part), mixed))
    });
    parts
        .flatten()
        .chain(stream::once(ready(EOF.clone())))
        .boxed()
}

/// Whether a client wants the responses as the parts of a `multipart/mixed` body.
///
/// `accept` has the values of the header `Accept`, one for each time that it is
/// there. They count as if they were one value with commas between them. See
/// [`is_accept_multipart_mixed`] for the type.
///
/// The client gets parts if it wants them more than `application/json` and
/// `application/graphql-response+json`, or as much and names them first. A range such
/// as `*/*` gives a weight to the two types of JSON, but is no name, and does not ask
/// for parts. A type with the weight 0 is not accepted, and one with a malformed
/// weight is left out.
pub fn accepts_multipart_mixed<'a>(accept: impl IntoIterator<Item = &'a str>) -> bool {
    let mut wanted = Wanted::default();
    accept.into_iter().for_each(|value| wanted.read(value));
    wanted.is_mixed()
}

/// Check accept is multipart-mixed
///
/// This is for a header that is there once. [`accepts_multipart_mixed`] takes all of
/// its values.
///
/// # Example header
///
/// ```text
/// Accept: multipart/mixed; boundary="graphql"; subscriptionSpec="1.0"
/// ```
///
/// the value for boundary should always be `graphql`, and the value
/// for `subscriptionSpec` should always be `1.0`.
///
/// Reference: <https://www.apollographql.com/docs/router/executing-operations/subscription-multipart-protocol/>
pub fn is_accept_multipart_mixed(accept: &str) -> bool {
    accepts_multipart_mixed([accept])
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures_util::future::pending;

    use super::*;
    use crate::Value;

    /// Fires at once the first time, and never again.
    #[derive(Default)]
    struct Once(AtomicBool);

    impl Timer for Once {
        fn delay(&self, _duration: Duration) -> BoxFuture<'static, ()> {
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
            assert_eq!(is_accept_multipart_mixed(&accept), expected, "{accept}");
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
            assert_eq!(is_accept_multipart_mixed(&one), expected, "{one}");
        }
    }

    #[tokio::test]
    async fn test_mixed_stream() {
        let (sender, input) = futures_channel::mpsc::unbounded();
        let mut output = create_multipart_mixed_stream(input, Once::default(), Duration::ZERO);
        assert_eq!(output.next().await, Some(PART_HEADER.clone()));
        assert_eq!(output.next().await, Some(HEARTBEAT.clone()));
        assert_eq!(output.next().await, Some(CRLF.clone()));

        sender
            .unbounded_send(Response::new(Value::from(1)))
            .unwrap();
        drop(sender);
        let rest = output.collect::<Vec<_>>().await.concat();
        assert_eq!(
            String::from_utf8(rest).unwrap(),
            "--graphql\r\nContent-Type: application/json\r\n\r\n{\"payload\":{\"data\":1}}\r\n--graphql--\r\n"
        );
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
                Response::refused_with(http::StatusCode::BAD_REQUEST, error()),
                r#"{"payload":null,"errors":[{"message":"no"}]}"#,
            ),
        ] {
            let is_last = response.is_transport_error();
            let input = stream::iter([response, Response::new(1)]);
            let timer = Once(AtomicBool::new(true));
            let output = create_multipart_mixed_stream(input, timer, Duration::ZERO);
            let output = output.collect::<Vec<_>>().await;
            assert_eq!(String::from_utf8_lossy(&output[1]), expected);
            // Three pieces for each part, and the end.
            assert_eq!(output.len(), if is_last { 4 } else { 7 });
        }
    }
}
