// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of the body of a request that is refused.

use std::{
    future::poll_fn,
    task::{Context, Poll, ready},
    time::Duration,
};

use futures_util::{StreamExt, future::select, stream::Fuse, task::noop_waker_ref};

use super::{MultipartOptions, RequestBody, RequestOptions};
use crate::runtime::{Spawn, Timer};

/// How long the rest of a body is read, all in all. A client that is not much slower than
/// that has sent it by then. One that sends a byte now and then keeps a task for no longer.
const MOST_TIME: Duration = Duration::from_secs(10);

/// How many pieces are taken before other tasks have their turn.
const PIECES_AT_ONCE: usize = 64;

/// What is left of the body of a request that is refused, for
/// [`IncomingRequest::with_rest`](super::IncomingRequest::with_rest).
///
/// Most clients read the answer only once they have sent their whole body. A server that
/// closes the connection before that takes the answer away from them.
pub struct RestOfBody {
    /// Can be asked again after its end, which may be before the request is refused.
    body: Fuse<RequestBody>,
    /// How many bytes are read at most.
    left: usize,
}

impl RestOfBody {
    /// Reads it in a task and keeps nothing of it, so that the client can read the answer,
    /// which is sent at the same time.
    ///
    /// The task ends with the body, and so with the connection. It also ends after as many
    /// bytes as a body of this type may have, and after 10 seconds. The body is dropped then,
    /// and the server should close the connection.
    pub fn discard(mut self, spawner: impl Spawn, timer: impl Timer) {
        let task = async move {
            select(timer.delay(MOST_TIME), poll_fn(|cx| self.poll(cx))).await;
        };
        // Without a runtime the body is dropped here.
        let _ = spawner.spawn_obj(Box::pin(task).into());
    }

    /// The rest of this body, if the client still has some of it to send.
    pub(super) fn of(body: Fuse<RequestBody>, limit: usize) -> Option<Self> {
        let mut rest = Self { body, left: limit };
        let mut cx = Context::from_waker(noop_waker_ref());
        // The answer waits for this. A body that came whole is one piece, and its end.
        let is_over = (0..2).any(|_| rest.take_piece(&mut cx) == Poll::Ready(true));
        (!is_over).then_some(rest)
    }

    /// Is ready when no more is to be read.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        for _ in 0..PIECES_AT_ONCE {
            if ready!(self.take_piece(cx)) {
                return Poll::Ready(());
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    /// Says whether this was the last piece to read.
    fn take_piece(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        let piece = ready!(self.body.poll_next_unpin(cx));
        let left = piece.and_then(|piece| self.left.checked_sub(piece.ok()?.len()));
        self.left = left.unwrap_or(0);
        Poll::Ready(left.is_none())
    }
}

/// How many bytes of the rest are read at most: as many as may come in a body of this type
/// that is not refused.
pub(super) fn limit(options: &RequestOptions, is_multipart: bool) -> usize {
    if !is_multipart {
        return options.max_json_size;
    }
    let files = options.multipart.max_upload_size;
    // Without a limit it is the one that there is by default.
    let files = files.or(MultipartOptions::default().max_upload_size);
    files.unwrap_or(0).max(options.max_json_size)
}
