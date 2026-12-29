// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The WebSocket of a request that this crate accepts itself.
//!
//! The one of axum keeps its buffers as long as it is open, as large as the longest
//! message was. Here a long message goes out in several frames, and what a long frame of
//! the client took is given back.

use std::{
    future::Future,
    io::{self, Read, Write},
    pin::Pin,
    task::ready,
};

use axum::{
    body::Body,
    extract::{FromRequestParts, WebSocketUpgrade},
    http::{
        HeaderValue, Response, StatusCode, Version,
        header::{
            CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL, UPGRADE,
        },
        request::Parts,
    },
    response::IntoResponse,
};
use bytes::Bytes;
use graphql_turbo::{
    futures_util::task::{Context, Poll},
    http::{AcceptedWebSocket, WebSocketProtocols, WsClosed, WsFrame, WsMessage, WsTransport},
};
use hyper::{
    rt::{Read as _, ReadBuf, Write as _},
    upgrade::{OnUpgrade, Upgraded},
};
use tungstenite::{
    Error, Message,
    error::CapacityError,
    handshake::derive_accept_key,
    protocol::{
        CloseFrame, Role, WebSocketConfig, WebSocketContext,
        frame::{
            Frame,
            coding::{Data, OpCode},
        },
    },
};

/// How long a frame is of a message that is sent in several.
const FRAME: usize = 16 * 1024;

/// How many bytes wait at most to be written: a frame and the answer to a ping, with the
/// heads of both. A new frame is handed over when all before it is out, so one always has
/// place.
const MAX_WAITING: usize = FRAME + 256;

/// Accepts the WebSocket of a request, with the protocol that was negotiated. The socket is
/// there once the client has the response.
pub(crate) async fn accept(
    parts: &mut Parts,
    protocol: WebSocketProtocols,
) -> Result<(Response<Body>, OnUpgrade), Response<Body>> {
    let upgrade = parts.extensions.get::<OnUpgrade>().cloned();
    // This has all rules for such a request, over HTTP/2 as well. It takes the upgrade out of
    // the request, and does nothing with it unless it is told to.
    let checked = WebSocketUpgrade::from_request_parts(parts, &()).await;
    drop(checked.map_err(IntoResponse::into_response)?);
    let upgrade = upgrade.ok_or_else(|| StatusCode::UPGRADE_REQUIRED.into_response())?;

    let mut response = Response::new(Body::empty());
    if parts.version <= Version::HTTP_11 {
        let key = parts.headers.get(SEC_WEBSOCKET_KEY);
        let key = derive_accept_key(key.map_or(&[], HeaderValue::as_bytes));
        let key = HeaderValue::try_from(key)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let headers = response.headers_mut();
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(SEC_WEBSOCKET_ACCEPT, key);
    }
    response.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(protocol.sec_websocket_protocol()),
    );
    Ok((response, upgrade))
}

/// Whether a frame or a message has more bytes than the connection was accepted with.
pub(crate) fn is_too_large(error: &Error) -> bool {
    matches!(error, Error::Capacity(CapacityError::MessageTooLong { .. }))
}

/// A socket that was accepted. It waits until the client has the response.
pub(crate) struct Socket {
    stream: Stream,
    context: WebSocketContext,
    config: WebSocketConfig,
    /// The frame that is sent next.
    next: Option<Message>,
    /// What is left after it of a message that is sent in several frames.
    rest: Bytes,
}

impl Socket {
    pub(crate) fn new(
        upgrade: OnUpgrade,
        accepted: &AcceptedWebSocket,
        max_json_size: usize,
    ) -> Self {
        let max_frame_size = accepted.max_frame_size();
        let config = WebSocketConfig::default()
            .read_buffer_size(accepted.read_buffer_size())
            // A frame goes out at once, and not together with the next one.
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_WAITING)
            .max_frame_size(Some(max_frame_size))
            // The connection is what refuses a message, so that the client gets the reason.
            // This one only counts whole frames, so it needs room for one more.
            .max_message_size(Some(max_json_size.saturating_add(max_frame_size)));
        Self {
            stream: Stream {
                upgrade: Upgrade::Waiting(upgrade),
                position: Position::default(),
                buffer_size: accepted.read_buffer_size() as u64,
                has_grown: false,
            },
            context: WebSocketContext::new(Role::Server, Some(config)),
            config,
            next: None,
            rest: Bytes::new(),
        }
    }

    /// The frame to send next, if there is one.
    fn next_frame(&mut self) -> Option<Message> {
        if self.next.is_some() || self.rest.is_empty() {
            return self.next.take();
        }
        let part = self.rest.split_to(FRAME.min(self.rest.len()));
        let is_last = self.rest.is_empty();
        let frame = Frame::message(part, OpCode::Data(Data::Continue), is_last);
        Some(Message::Frame(frame))
    }

    /// Gives back the buffer that a long frame was read into, after a whole message.
    ///
    /// The context has nothing then that a new one does not have: all that was read is
    /// taken, as a stream that has grown is only read to the end of a frame. No other
    /// message has begun, and no answer waits once all is flushed. If the client does not
    /// take the answer now, a later message does this.
    fn shrink(&mut self, cx: &mut Context<'_>) {
        if self.stream.has_grown
            && self.stream.position.is_between_frames()
            && self.context.can_write()
            && self.context.flush(&mut self.stream.with(cx)).is_ok()
        {
            self.context = WebSocketContext::new(Role::Server, Some(self.config));
            self.stream.has_grown = false;
        }
    }
}

impl WsTransport for Socket {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        Poll::Ready(match self.context.read(&mut self.stream.with(cx)) {
            Ok(message @ (Message::Text(_) | Message::Binary(_))) => {
                self.shrink(cx);
                Some(WsFrame::Message(message.into_data()))
            }
            // These have an answer already, which the connection flushes before it reads on.
            Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_) | Message::Frame(_)) => {
                Some(WsFrame::Alive)
            }
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                return Poll::Pending;
            }
            Err(error) if is_too_large(&error) => Some(WsFrame::TooLarge),
            Err(_) => None,
        })
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        if self.next.is_none() && self.rest.is_empty() {
            return Poll::Ready(Ok(()));
        }
        self.poll_flush(cx)
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        self.next = Some(match message {
            WsMessage::Text(text) if text.len() > FRAME => {
                self.rest = text.into();
                let first = self.rest.split_to(FRAME);
                Message::Frame(Frame::message(first, OpCode::Data(Data::Text), false))
            }
            WsMessage::Text(text) => Message::Text(text.into()),
            WsMessage::Ping => Message::Ping(Bytes::new()),
            WsMessage::Pong(payload) => Message::Pong(payload),
            WsMessage::Close(code, reason) => Message::Close(Some(CloseFrame {
                code: code.code().into(),
                reason: reason.into(),
            })),
        });
        Ok(())
    }

    /// Hands over one frame after the other, each when all before it is out. So no more
    /// than a frame is ever copied into the buffer that is kept, and there is always place
    /// for it.
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        loop {
            match self.context.flush(&mut self.stream.with(cx)) {
                Ok(()) => {}
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Poll::Pending;
                }
                // Both sides have closed it. What it reads next says so.
                Err(Error::ConnectionClosed) => return Poll::Ready(Ok(())),
                Err(_) => return Poll::Ready(Err(WsClosed)),
            }
            let Some(message) = self.next_frame() else {
                return Poll::Ready(Ok(()));
            };
            match self.context.write(&mut self.stream.with(cx), message) {
                Ok(()) => {}
                // It is taken in any case, also if the client has no room for it now.
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Poll::Ready(Err(WsClosed)),
            }
        }
    }
}

/// The connection of a request, which is there once the client has the response.
enum Upgrade {
    Waiting(OnUpgrade),
    Done(Upgraded),
}

impl Upgrade {
    /// It is an error if the client is gone before.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Pin<&mut Upgraded>>> {
        if let Self::Waiting(upgrade) = self {
            match ready!(Pin::new(upgrade).poll(cx)) {
                Ok(upgraded) => *self = Self::Done(upgraded),
                Err(error) => return Poll::Ready(Err(io::Error::other(error))),
            }
        }
        match self {
            Self::Done(upgraded) => Poll::Ready(Ok(Pin::new(upgraded))),
            Self::Waiting(_) => Poll::Pending,
        }
    }
}

/// What the frames are read from and written to.
struct Stream {
    upgrade: Upgrade,
    position: Position,
    /// How many bytes the buffer to read into has at first.
    buffer_size: u64,
    /// Whether that buffer had to grow. No read goes past the end of a frame then, so that
    /// it is empty after one.
    has_grown: bool,
}

impl Stream {
    fn with<'a, 'b>(&'a mut self, cx: &'a mut Context<'b>) -> Io<'a, 'b> {
        Io { stream: self, cx }
    }
}

/// The stream for as long as a task polls it, as the WebSocket library knows no tasks.
struct Io<'a, 'b> {
    stream: &'a mut Stream,
    cx: &'a mut Context<'b>,
}

fn or_would_block<T>(polled: Poll<io::Result<T>>) -> io::Result<T> {
    match polled {
        Poll::Ready(result) => result,
        Poll::Pending => Err(io::ErrorKind::WouldBlock.into()),
    }
}

impl Read for Io<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let stream = &mut *self.stream;
        let mut most = buffer.len();
        if stream.has_grown {
            most = usize::try_from(stream.position.missing()).map_or(most, |rest| rest.min(most));
        }
        let mut buffer = ReadBuf::new(buffer.get_mut(..most).unwrap_or_default());
        let upgraded = or_would_block(stream.upgrade.poll(self.cx))?;
        or_would_block(upgraded.poll_read(self.cx, buffer.unfilled()))?;
        let read = buffer.filled();
        stream.position.advance(read);
        // The buffer is made as long as the frame when its head is there. If all of the frame
        // is there already it had room for it.
        if stream.position.rest > 0 && stream.position.length > stream.buffer_size {
            stream.has_grown = true;
        }
        Ok(read.len())
    }
}

impl Write for Io<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let upgraded = or_would_block(self.stream.upgrade.poll(self.cx))?;
        or_would_block(upgraded.poll_write(self.cx, bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        let upgraded = or_would_block(self.stream.upgrade.poll(self.cx))?;
        or_would_block(upgraded.poll_flush(self.cx))
    }
}

/// Where in a frame of the client the bytes end that were read.
#[derive(Default)]
struct Position {
    head: [u8; 14],
    /// How many bytes of the head are there. It is 0 again once the head is complete.
    head_length: usize,
    /// How many bytes the last frame has whose head is complete, without the head.
    length: u64,
    /// How many of them are not there yet.
    rest: u64,
}

impl Position {
    fn is_between_frames(&self) -> bool {
        self.rest == 0 && self.head_length == 0
    }

    /// How many bytes there are at least until the frame ends.
    fn missing(&self) -> u64 {
        if self.rest > 0 {
            return self.rest;
        }
        let whole = if self.head_length < 2 {
            2
        } else {
            let mask = if self.head[1] & 0x80 == 0 { 0 } else { 4 };
            mask + match self.head[1] & 0x7f {
                126 => 4,
                127 => 10,
                _ => 2,
            }
        };
        whole - self.head_length as u64
    }

    fn advance(&mut self, mut bytes: &[u8]) {
        loop {
            let skipped = usize::try_from(self.rest).map_or(bytes.len(), |n| n.min(bytes.len()));
            self.rest -= skipped as u64;
            bytes = bytes.get(skipped..).unwrap_or_default();
            let Some((&byte, next)) = bytes.split_first() else {
                return;
            };
            bytes = next;
            if let Some(place) = self.head.get_mut(self.head_length) {
                *place = byte;
            }
            self.head_length += 1;
            if self.missing() == 0 {
                let [_, short, long @ ..] = self.head;
                self.length = match short & 0x7f {
                    126 => u64::from(u16::from_be_bytes([long[0], long[1]])),
                    127 => {
                        let [a, b, c, d, e, f, g, h, ..] = long;
                        u64::from_be_bytes([a, b, c, d, e, f, g, h])
                    }
                    short => u64::from(short),
                };
                self.rest = self.length;
                self.head_length = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end of a frame is found however the bytes come.
    #[test]
    fn test_position() {
        let frame = |length: usize, is_masked: bool| {
            let mask = if is_masked { 0x80 } else { 0 };
            let mut bytes = match length {
                0..126 => vec![0x81, mask | length as u8],
                126..65_536 => [&[0x81, mask | 126], &(length as u16).to_be_bytes()[..]].concat(),
                _ => [&[0x81, mask | 127], &(length as u64).to_be_bytes()[..]].concat(),
            };
            bytes.resize(bytes.len() + usize::from(is_masked) * 4 + length, 0xff);
            bytes
        };
        for is_masked in [false, true] {
            let frames = [0, 1, 125, 126, 127, 65_535, 65_536, 0, 3].map(|n| frame(n, is_masked));
            let bytes = frames.concat();
            for step in [1, 2, 3, 7, 4_096, 100_000] {
                let mut position = Position::default();
                let mut at = 0;
                let ends: Vec<_> = frames
                    .iter()
                    .scan(0, |end, frame| {
                        *end += frame.len();
                        Some(*end)
                    })
                    .collect();
                for part in bytes.chunks(step) {
                    position.advance(part);
                    at += part.len();
                    assert_eq!(position.is_between_frames(), ends.contains(&at), "{at}");
                    let end = ends.iter().find(|end| **end > at).copied();
                    let end = end.unwrap_or(at + 2);
                    assert!((1..=(end - at) as u64).contains(&position.missing()));
                }
                assert!(position.is_between_frames());
            }
        }
    }
}
