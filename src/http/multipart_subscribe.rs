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

use super::accept::has;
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

/// How much a type of an `Accept` header is wanted, in thousandths.
fn quality(mime: &Mime) -> i32 {
    mime.get_param("q")
        .and_then(|value| value.as_str().parse::<f32>().ok())
        .map_or(1000, |quality| (quality * 1000.0) as i32)
}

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

/// Check accept is multipart-mixed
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
    // It has parameters. Most clients name types without any, and then nothing
    // needs to be read.
    if !has(accept, b';') {
        return false;
    }

    // Of those that are wanted as much, the first one counts.
    let mut wanted = None;
    for item in accept.split(',') {
        let Ok(mime) = item.trim().parse::<Mime>() else {
            continue;
        };
        let quality = quality(&mime);
        if let Some(is_mixed) = is_mixed(&mime)
            && wanted.is_none_or(|(most, _)| quality > most)
        {
            wanted = Some((quality, is_mixed));
        }
    }
    wanted.is_some_and(|(_, is_mixed)| is_mixed)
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
            (format!("{MIXED}; q=x, application/json;q=0.6"), true),
            ("multipart/mixed; boundary=graphql".to_string(), false),
            ("text/html; q=0.5".to_string(), false),
        ] {
            assert_eq!(is_accept_multipart_mixed(&accept), expected, "{accept}");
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
