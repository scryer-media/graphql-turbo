use std::time::Duration;

use bytes::Bytes;
use futures_util::{
    Stream, StreamExt,
    future::{Either, select},
    stream::BoxStream,
};
use mime::Mime;

use crate::{Response, runtime::Timer};

static PART_HEADER: Bytes =
    Bytes::from_static(b"--graphql\r\nContent-Type: application/json\r\n\r\n");
static EOF: Bytes = Bytes::from_static(b"--graphql--\r\n");
static CRLF: Bytes = Bytes::from_static(b"\r\n");
static HEARTBEAT: Bytes = Bytes::from_static(b"{}\r\n");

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

fn mixed_stream<'a>(
    mut input: BoxStream<'a, Response>,
    timer: Box<dyn Timer>,
    heartbeat_interval: Duration,
) -> BoxStream<'a, Bytes> {
    asynk_strim::stream_fn(move |mut yielder| async move {
        let mut heartbeat = timer.delay(heartbeat_interval);
        loop {
            // A response comes first if both are ready.
            match select(input.next(), &mut heartbeat).await {
                Either::Left((Some(resp), _)) => {
                    yielder.yield_item(PART_HEADER.clone()).await;
                    yielder.yield_item(Bytes::from(resp.into_json_text())).await;
                    yielder.yield_item(CRLF.clone()).await;
                }
                Either::Left((None, _)) => break,
                Either::Right(_) => {
                    heartbeat = timer.delay(heartbeat_interval);
                    yielder.yield_item(PART_HEADER.clone()).await;
                    yielder.yield_item(HEARTBEAT.clone()).await;
                }
            }
        }

        yielder.yield_item(EOF.clone()).await;
    })
    .boxed()
}

fn parse_accept(accept: &str) -> Vec<Mime> {
    let mut items = accept
        .split(',')
        .map(str::trim)
        .filter_map(|item| {
            let mime: Mime = item.parse().ok()?;
            let q = mime
                .get_param("q")
                .and_then(|value| Some((value.as_str().parse::<f32>().ok()? * 1000.0) as i32))
                .unwrap_or(1000);
            Some((mime, q))
        })
        .collect::<Vec<_>>();
    items.sort_by(|(_, qa), (_, qb)| qb.cmp(qa));
    items.into_iter().map(|(mime, _)| mime).collect()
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
    if !accept.bytes().any(|byte| byte == b';') {
        return false;
    }

    for mime in parse_accept(accept) {
        if mime.type_() == mime::APPLICATION && mime.subtype() == mime::JSON {
            return false;
        }

        if mime.type_() == mime::MULTIPART
            && mime.subtype() == "mixed"
            && mime.get_param(mime::BOUNDARY).map(|value| value.as_str()) == Some("graphql")
            && mime
                .get_param("subscriptionSpec")
                .map(|value| value.as_str())
                == Some("1.0")
        {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures_util::future::{BoxFuture, pending, ready};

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

    #[tokio::test]
    async fn test_mixed_stream() {
        let (sender, input) = futures_channel::mpsc::unbounded();
        let mut output = create_multipart_mixed_stream(input, Once::default(), Duration::ZERO);
        assert_eq!(output.next().await, Some(PART_HEADER.clone()));
        assert_eq!(output.next().await, Some(HEARTBEAT.clone()));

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
