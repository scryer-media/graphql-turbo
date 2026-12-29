// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What is left of the body of a request that is refused.

use std::{
    future::poll_fn,
    task::{Context, Poll, ready},
    time::Duration,
};

use futures_util::{StreamExt, future::select, stream::Fuse, task::noop_waker_ref};
use http::Version;

use super::{MultipartOptions, RequestBody, RequestOptions};
use crate::runtime::Runtime;

/// How long the rest of a body is read, all in all. A client that is not much slower than
/// that has sent it by then. One that sends a byte now and then keeps a task for no longer.
const MOST_TIME: Duration = Duration::from_secs(10);

/// How many pieces are taken before other tasks have their turn.
const PIECES_AT_ONCE: usize = 64;

/// What happens to the rest of the body of a request that is refused. Without
/// [`RequestHead::refused_body`](super::RequestHead::refused_body) the version of HTTP decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusedBody {
    /// It is dropped. With HTTP/2 that ends one stream of the connection, and the client still
    /// gets the answer. It is also right for a server that reads the rest itself.
    Drop,
    /// It is read. Most clients read the answer only once they have sent their whole body, and
    /// a server that closes the connection before that takes the answer away from them. That
    /// is how it is with HTTP/1.
    Discard,
}

impl RefusedBody {
    /// With HTTP/1 the body is all that a connection has until its end. Later versions have
    /// streams.
    pub(super) fn of(version: Version) -> Self {
        match version {
            Version::HTTP_2 | Version::HTTP_3 => Self::Drop,
            _ => Self::Discard,
        }
    }

    /// Does that with what the client still has to send, if it is anything.
    pub(super) fn handle(self, body: Fuse<RequestBody>, limit: usize, runtime: &Runtime) {
        match self {
            Self::Drop => drop(body),
            Self::Discard => {
                if let Some(rest) = RestOfBody::of(body, limit) {
                    rest.discard(runtime);
                }
            }
        }
    }
}

/// What is left of the body of a request that is refused.
struct RestOfBody {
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
    fn discard(mut self, runtime: &Runtime) {
        let timer = runtime.timer.clone();
        let task = async move {
            select(timer.delay(MOST_TIME), poll_fn(|cx| self.poll(cx))).await;
        };
        // Without a runtime the body is dropped here.
        let _ = runtime.spawn(Box::pin(task));
    }

    /// The rest of this body, if the client still has some of it to send.
    fn of(body: Fuse<RequestBody>, limit: usize) -> Option<Self> {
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
