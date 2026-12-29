// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A socket that is made of a stream and of what sends a message.

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, ready},
};

use futures_util::stream::Stream;

use super::{WsClosed, WsFrame, WsMessage, WsTransport};

/// A [`WsTransport`] for a server whose socket is a stream of messages, and something that
/// sends a whole message: a sink, a channel or a method.
///
/// The connection waits until a message is sent before it makes the next one, so nothing
/// piles up, and [`write_timeout`] ends it if the client takes nothing.
///
/// A long message is not sent in parts, so the client has to take all of it in that time
/// unless what sends it wakes the task for each piece. If the server can send a message in
/// several frames, or answers ping frames itself in a way that has to be flushed, implement
/// [`WsTransport`] for its socket.
///
/// [`write_timeout`]: crate::http::WebSocketOptions::write_timeout
pub struct MessageTransport {
    frames: Pin<Box<dyn Stream<Item = WsFrame> + Send>>,
    sender: Box<dyn SendOne + Send>,
}

impl MessageTransport {
    /// Creates it of what the client says, and of what sends a message with `sink` and
    /// returns that for the next one. The client gets each message as a whole, so there is
    /// no [`WsMessage::Part`].
    ///
    /// The stream has a [`WsFrame::Ping`] for each ping frame that the server does not
    /// answer itself.
    ///
    /// ```
    /// use futures_util::{Stream, StreamExt, sink::{Sink, SinkExt}};
    /// use graphql_turbo::http::{MessageTransport, WsClosed, WsFrame, WsMessage};
    ///
    /// fn transport(
    ///     messages: impl Stream<Item = String> + Send + 'static,
    ///     sink: impl Sink<WsMessage> + Send + Unpin + 'static,
    /// ) -> MessageTransport {
    ///     let frames = messages.map(|text| WsFrame::Message(text.into()));
    ///     MessageTransport::new(frames, sink, |mut sink, message| async move {
    ///         sink.send(message).await.map_err(|_| WsClosed)?;
    ///         Ok(sink)
    ///     })
    /// }
    /// ```
    pub fn new<K, F, Sending>(
        frames: impl Stream<Item = WsFrame> + Send + 'static,
        sink: K,
        send: F,
    ) -> Self
    where
        K: Send + 'static,
        F: FnMut(K, WsMessage) -> Sending + Send + 'static,
        Sending: Future<Output = Result<K, WsClosed>> + Send + 'static,
    {
        Self {
            frames: Box::pin(frames),
            sender: Box::new(Sender {
                sink: Some(sink),
                send,
                sending: Box::pin(None),
            }),
        }
    }
}

impl WsTransport for MessageTransport {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        self.frames.as_mut().poll_next(cx)
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.sender.poll(cx)
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        self.sender.start(message)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.sender.poll(cx)
    }

    fn takes_parts(&self) -> bool {
        false
    }
}

/// What sends one message at a time.
trait SendOne {
    fn start(&mut self, message: WsMessage) -> Result<(), WsClosed>;

    /// Whether the last message is out.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>>;
}

struct Sender<K, F, Sending> {
    /// Gone while a message is being sent, and once that failed.
    sink: Option<K>,
    send: F,
    /// Has one place, which each message takes again.
    sending: Pin<Box<Option<Sending>>>,
}

impl<K, F, Sending> SendOne for Sender<K, F, Sending>
where
    F: FnMut(K, WsMessage) -> Sending,
    Sending: Future<Output = Result<K, WsClosed>>,
{
    fn start(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        let sink = self.sink.take().ok_or(WsClosed)?;
        self.sending.set(Some((self.send)(sink, message)));
        Ok(())
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        if let Some(sending) = self.sending.as_mut().as_pin_mut() {
            let sent = ready!(sending.poll(cx));
            self.sending.set(None);
            self.sink = Some(sent?);
        }
        Poll::Ready(match self.sink {
            Some(_) => Ok(()),
            None => Err(WsClosed),
        })
    }
}
