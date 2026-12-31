// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A stream of the responses that a future sends.
//!
//! A future that is polled can only say that it is done, or that it waits. So
//! [`send`] leaves the response with the thread and waits, and the stream, which
//! polled the future on this thread, has it as its next item. Nothing is allocated for
//! that, and a stream that waits is as large as its future.

use std::{
    cell::{Cell, RefCell},
    pin::Pin,
    task::{Context, Poll},
    thread::AccessError,
};

use futures_util::Stream;

use crate::Response;

thread_local! {
    static SENT: Sent = const {
        Sent {
            response: RefCell::new(None),
            context: Cell::new(None),
        }
    };
}

/// Reads what the thread has.
// `LocalKey::with` is no inline function, so it depends on what else is compiled whether it is
// part of who calls it, and that is for each event. It panics in the same case: a destructor
// of the thread polls a stream, after what is here is gone.
#[inline]
fn with_sent<R>(read: impl FnOnce(&Sent) -> R) -> R {
    match SENT.try_with(read) {
        Ok(read) => read,
        Err(err) => is_gone(err),
    }
}

#[cold]
#[inline(never)]
fn is_gone(err: AccessError) -> ! {
    panic!("a stream of responses is polled while its thread ends: {err}")
}

/// What there is for the innermost stream that this thread polls.
struct Sent {
    /// What its future has sent.
    response: RefCell<Option<Response>>,
    /// The address of the context that it is polled with, which is only compared. Nothing
    /// if no stream is polled.
    context: Cell<Option<*const ()>>,
}

impl Sent {
    /// What is there, which is looked at first: a response is large to move.
    #[inline]
    fn take(&self) -> Option<Response> {
        let mut response = self.response.borrow_mut();
        match *response {
            Some(_) => response.take(),
            None => None,
        }
    }

    /// Has `put` leave a response, unless there is one that was sent in this poll.
    #[inline]
    fn leave(&self, cx: &Context<'_>, put: impl FnOnce(&mut Option<Response>)) {
        let context = self.context.get();
        debug_assert!(context.is_some(), "a response is sent, but not in a stream");
        if let response @ None = &mut *self.response.borrow_mut() {
            put(response);
        }
        // The stream is polled for the next item, and its future with it. What that
        // polls with a waker of its own has to be woken, or it is not polled again.
        // Such is what is in a `FuturesUnordered`. That takes a context of its own,
        // while the one of the stream is still borrowed, so the two addresses differ.
        if context != Some(address(cx)) {
            cx.waker().wake_by_ref();
        }
    }
}

pin_project_lite::pin_project! {
    /// The responses that `F` sends with [`send`], until it is done.
    pub(crate) struct ResponseStream<F> {
        // Nothing once it is done.
        #[pin]
        future: Option<F>,
    }
}

impl<F: Future<Output = ()>> ResponseStream<F> {
    pub(crate) fn new(future: F) -> Self {
        Self {
            future: Some(future),
        }
    }
}

impl<F: Future<Output = ()>> Stream for ResponseStream<F> {
    type Item = Response;

    #[inline]
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Response>> {
        let mut this = self.project();
        with_sent(|sent| {
            let Some(future) = this.future.as_mut().as_pin_mut() else {
                return Poll::Ready(None);
            };
            let mut around = Around::enter(sent, cx);
            let is_done = future.poll(cx).is_ready();
            // What nearly each response takes: a move from there to who asked for it.
            if !is_done && around.response.is_none() {
                around.leave();
                return match sent.take() {
                    None => Poll::Pending,
                    response => Poll::Ready(response),
                };
            }
            let response = sent.take();
            around.leave();
            if is_done {
                this.future.set(None);
            }
            match response {
                None if is_done => Poll::Ready(None),
                None => Poll::Pending,
                response => Poll::Ready(response),
            }
        })
    }
}

/// What the stream that polls this one has sent, in the same poll, while this one is
/// polled. It is put back, also if the future of this one panics.
struct Around<'a> {
    sent: &'a Sent,
    response: Option<Response>,
    context: Option<*const ()>,
    is_left: bool,
}

impl<'a> Around<'a> {
    #[inline]
    fn enter(sent: &'a Sent, cx: &Context<'_>) -> Self {
        Self {
            sent,
            response: sent.take(),
            context: sent.context.replace(Some(address(cx))),
            is_left: false,
        }
    }

    /// Nothing is there any more, or it is of the stream that is left.
    #[inline]
    fn leave(&mut self) {
        self.is_left = true;
        self.sent.context.set(self.context);
        if self.response.is_some() {
            self.sent.response.replace(self.response.take());
        }
    }
}

impl Drop for Around<'_> {
    #[inline]
    fn drop(&mut self) {
        if !self.is_left {
            drop(self.sent.take());
            self.leave();
        }
    }
}

/// Whether the future that waits now does so because it sent a response.
#[cold]
#[inline(never)]
pub(crate) fn has_sent() -> bool {
    with_sent(|sent| sent.response.borrow().is_some())
}

fn address(cx: &Context<'_>) -> *const () {
    std::ptr::from_ref(cx).cast()
}

/// Makes `response` the next item of the innermost [`ResponseStream`] that polls this,
/// and goes on when the one after it is asked for.
///
/// Several can be sent at once, with `join` for example, and come one after the other.
/// Anywhere but in a stream it is a mistake, which panics in a build with debug
/// assertions.
pub(crate) fn send(response: Response) -> Sending {
    Sending(Some(response))
}

/// See [`send`].
#[must_use]
pub(crate) struct Sending(Option<Response>);

impl Future for Sending {
    type Output = ();

    // Each event polls it twice, and the second time there is nothing to do.
    #[inline]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0.is_none() {
            return Poll::Ready(());
        }
        leave_with_thread(&mut self.0, cx);
        Poll::Pending
    }
}

/// The same as [`send`] for a response that is made where the stream takes it from, so it is
/// not moved there. It is made once, and what it is made of is dropped then: who sends it may
/// wait for long to be asked for the next one.
#[cfg(feature = "shared-subscriptions")]
pub(crate) fn send_made<T>(from: T, make: impl FnOnce(&T) -> Response) -> impl Future<Output = ()> {
    let (mut from, mut make) = (Some(from), Some(make));
    std::future::poll_fn(move |cx| {
        if make.is_none() {
            return Poll::Ready(());
        }
        with_sent(|sent| {
            sent.leave(cx, |response| {
                if let Some(from) = &from
                    && let Some(make) = make.take()
                {
                    *response = Some(make(from));
                }
            });
        });
        if make.is_none() {
            // This may run code of the application, for which nothing is borrowed any more.
            from = None;
        }
        Poll::Pending
    })
}

/// Takes the response, unless another one was sent in this poll. Then this one is for the
/// next.
// Once, whoever sends: then looking up what the thread has is part of it, and no call for
// each event.
#[inline(never)]
fn leave_with_thread(sending: &mut Option<Response>, cx: &Context<'_>) {
    // It is large, and this moves it once.
    with_sent(|sent| sent.leave(cx, |response| std::mem::swap(response, sending)));
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use futures_util::{
        FutureExt, StreamExt,
        future::{join, join3, poll_fn},
        stream::{FuturesUnordered, select_all},
    };

    use super::*;
    use crate::Value;

    fn response(number: i32) -> Response {
        Response::new(Value::from(number))
    }

    fn numbers(responses: Vec<Response>) -> Vec<Value> {
        responses.into_iter().map(|it| it.data).collect()
    }

    /// Waits once.
    async fn wait() {
        let mut waited = false;
        poll_fn(|cx| {
            cx.waker().wake_by_ref();
            match std::mem::replace(&mut waited, true) {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        })
        .await;
    }

    #[tokio::test]
    async fn what_is_sent_comes_in_order() {
        let mut stream = Box::pin(ResponseStream::new(async {
            // On its own stack frame, and after waiting for something else.
            let number = 1;
            send(response(number)).await;
            wait().await;
            for number in 2..5 {
                async { send(response(number)).await }.await;
            }
            wait().await;
        }));
        let sent = stream.by_ref().collect().await;
        assert_eq!(numbers(sent), [1, 2, 3, 4].map(Value::from));
        // It is still over when it is asked again.
        assert!(stream.next().await.is_none());
        assert!(SENT.with(Sent::take).is_none());
    }

    #[tokio::test]
    async fn streams_in_a_stream_have_their_own() {
        let inner = |from: i32| {
            Box::pin(ResponseStream::new(async move {
                for number in from..from + 3 {
                    wait().await;
                    send(response(number)).await;
                }
            }))
        };
        let stream = ResponseStream::new(async move {
            let mut together = select_all([inner(0), inner(10)]);
            while let Some(response) = together.next().await {
                send(response).await;
            }
        });
        let mut sent: Vec<i32> = numbers(stream.collect().await)
            .into_iter()
            .map(|it| <i32 as crate::InputType>::parse(Some(it)).ok().unwrap())
            .collect();
        sent.sort_unstable();
        assert_eq!(sent, [0, 1, 2, 10, 11, 12]);
    }

    /// The stream around has sent one when another stream is polled in it.
    #[tokio::test]
    async fn a_stream_inside_leaves_what_was_sent_around_it() {
        let stream = ResponseStream::new(async {
            let mut inner = Box::pin(ResponseStream::new(async {
                wait().await;
                send(response(10)).await;
                wait().await;
            }));
            let (_, inner) = join(send(response(1)), inner.next()).await;
            send(inner.unwrap()).await;
        });
        assert_eq!(
            numbers(Box::pin(stream).collect().await),
            [1, 10].map(Value::from)
        );
        assert!(SENT.with(Sent::take).is_none());
    }

    #[tokio::test]
    async fn what_is_sent_at_once_comes_one_after_the_other() {
        let stream = ResponseStream::new(async {
            join3(
                send(response(1)),
                async {
                    send(response(2)).await;
                    send(response(3)).await;
                },
                send(response(4)),
            )
            .await;
        });
        let mut sent = numbers(Box::pin(stream).collect().await);
        sent.sort_by_key(Value::to_string);
        assert_eq!(sent, [1, 2, 3, 4].map(Value::from));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic = "not in a stream"]
    fn nothing_is_sent_outside_of_a_stream() {
        drop(ResponseStream::new(async {}).boxed().next().now_or_never());
        send(response(1)).now_or_never();
    }

    #[test]
    fn what_was_sent_before_a_panic_is_of_no_other_stream() {
        let mut stream = Box::pin(ResponseStream::new(poll_fn(|cx| {
            let _ = send(response(1)).poll_unpin(cx);
            panic!("after it was sent");
        })));
        let polled = catch_unwind(AssertUnwindSafe(|| stream.next().now_or_never()));
        assert!(polled.is_err());
        assert!(SENT.with(Sent::take).is_none());

        let mut other = Box::pin(ResponseStream::new(async {
            wait().await;
            send(response(2)).await;
        }));
        assert!(other.next().now_or_never().is_none());
        assert_eq!(
            other.next().now_or_never().unwrap().unwrap().data,
            Value::from(2)
        );
    }

    #[test]
    fn a_stream_that_is_dropped_drops_its_future() {
        let counted = std::sync::Arc::new(());
        let mut stream = Box::pin(ResponseStream::new({
            let counted = counted.clone();
            async move {
                send(response(1)).await;
                drop(counted);
            }
        }));
        assert!(stream.next().now_or_never().is_some());
        assert_eq!(std::sync::Arc::strong_count(&counted), 2);
        drop(stream);
        assert_eq!(std::sync::Arc::strong_count(&counted), 1);
    }

    /// What it gives in twenty polls, and whether it is over then.
    fn polled(stream: impl Stream<Item = Response>) -> (Vec<Value>, bool) {
        let mut stream = Box::pin(stream);
        let mut all = Vec::new();
        for _ in 0..20 {
            match stream.next().now_or_never() {
                Some(Some(response)) => all.push(response.data),
                Some(None) => return (all, true),
                None => {}
            }
        }
        (all, false)
    }

    #[test]
    fn two_that_are_sent_at_once_come_one_after_the_other() {
        let stream = ResponseStream::new(async {
            futures_util::join!(send(response(1)), send(response(2)));
        });
        assert_eq!(polled(stream), (vec![Value::from(1), Value::from(2)], true));
    }

    #[test]
    fn a_stream_that_is_polled_after_something_was_sent_leaves_it() {
        let stream = ResponseStream::new(async {
            let mut inner = Box::pin(ResponseStream::new(async {
                wait().await;
                send(response(10)).await;
            }));
            let (_, of_inner) = futures_util::join!(send(response(1)), inner.next());
            assert_eq!(of_inner.unwrap().data, Value::from(10));
        });
        assert_eq!(polled(stream), (vec![Value::from(1)], true));
    }

    #[test]
    fn what_has_its_own_waker_goes_on() {
        let stream = ResponseStream::new(async {
            let mut all: FuturesUnordered<_> = (1..4).map(|it| send(response(it))).collect();
            while all.next().await.is_some() {}
        });
        let (sent, is_over) = polled(stream);
        assert!(is_over);
        assert_eq!(sent.len(), 3);
    }

    #[test]
    fn each_poll_can_be_on_another_thread() {
        let mut stream = Box::pin(ResponseStream::new(async {
            for number in 0..6 {
                wait().await;
                send(response(number)).await;
            }
        }));
        let mut all = Vec::new();
        loop {
            let polled = std::thread::spawn(move || {
                let polled = stream.next().now_or_never();
                (stream, polled)
            });
            let (back, polled) = polled.join().unwrap();
            stream = back;
            match polled {
                Some(Some(response)) => all.push(response.data),
                Some(None) => break,
                None => {}
            }
        }
        assert_eq!(all, [0, 1, 2, 3, 4, 5].map(Value::from));
    }
}
