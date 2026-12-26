// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    future::{BoxFuture, Either, ready, select},
    stream::{self, BoxStream},
};
use mime::Mime;

use super::accept::{has, parse_weight, split};
use crate::{Response, runtime::Timer};

static PART_HEADER: Bytes =
    Bytes::from_static(b"--graphql\r\nContent-Type: application/json\r\n\r\n");
static EOF: Bytes = Bytes::from_static(b"--graphql--\r\n");
static CRLF: Bytes = Bytes::from_static(b"\r\n");
static HEARTBEAT: Bytes = Bytes::from_static(b"{}");

/// Create a stream for `multipart/mixed` responses.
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
    };
    let parts = stream::unfold(mixed, move |mut mixed| async move {
        let timer = &mixed.timer;
        let heartbeat = mixed
            .heartbeat
            .get_or_insert_with(|| timer.delay(heartbeat_interval));
        // A response comes first if both are ready.
        let body = match select(mixed.input.next(), heartbeat).await {
            Either::Left((response, _)) => Bytes::from(response?.into_json_text()),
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

/// How much a type of an `Accept` header is wanted, in thousandths. `None` if that
/// is malformed.
fn quality(mime: &Mime) -> Option<u16> {
    mime.get_param("q")
        .map_or(Some(MOST), |value| parse_weight(value.as_str()))
}

/// The highest quality.
const MOST: u16 = 1_000;

/// Whether the type asks for a stream of parts. `None` if it is no answer.
fn is_mixed(mime: &Mime) -> Option<bool> {
    if mime.type_() == mime::APPLICATION && mime.subtype() == mime::JSON {
        return Some(false);
    }
    let has = |name: &str, wanted: &str| {
        mime.get_param(name)
            .is_some_and(|value| value.as_str() == wanted)
    };
    let is_mixed = mime.type_() == mime::MULTIPART
        && mime.subtype() == "mixed"
        && has("boundary", "graphql")
        && has("subscriptionSpec", "1.0");
    is_mixed.then_some(true)
}

/// Which of the two a client wants most: a stream of parts or JSON. It reads the
/// values of the header `Accept`, one after the other.
#[derive(Default)]
pub(super) struct MixedOrJson(Option<(u16, bool)>);

impl MixedOrJson {
    pub(super) fn read(&mut self, accept: &str) {
        // Of those that are wanted as much, the first one counts, so nothing goes
        // before this one.
        if self.0.is_some_and(|(most, _)| most == MOST) {
            return;
        }
        // Parts have parameters. Most clients name types without any, and then
        // nothing needs to be parsed.
        if !has(accept, b';') {
            if split(accept, b',').any(|range| range.eq_ignore_ascii_case("application/json")) {
                self.0 = Some((MOST, false));
            }
            return;
        }
        for item in split(accept, b',') {
            let Ok(mime) = item.parse::<Mime>() else {
                continue;
            };
            // What has the weight 0 is not accepted.
            if let Some(is_mixed) = is_mixed(&mime)
                && let Some(quality) = quality(&mime)
                && quality > self.0.map_or(0, |(most, _)| most)
            {
                self.0 = Some((quality, is_mixed));
            }
        }
    }

    pub(super) fn is_mixed(&self) -> bool {
        self.0.is_some_and(|(_, is_mixed)| is_mixed)
    }
}

/// Whether a client wants the responses as the parts of a `multipart/mixed` body.
///
/// `accept` has the values of the header `Accept`, one for each time that it is
/// there. They count as if they were one value with commas between them. See
/// [`is_accept_multipart_mixed`] for the type.
///
/// The client gets parts if it wants them more than `application/json`, or as much
/// and names them first. A type with the weight 0 is not accepted, and one with a
/// malformed weight is left out.
pub fn accepts_multipart_mixed<'a>(accept: impl IntoIterator<Item = &'a str>) -> bool {
    let mut wanted = MixedOrJson::default();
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
            "--graphql\r\nContent-Type: application/json\r\n\r\n{\"data\":1}\r\n--graphql--\r\n"
        );
    }
}
