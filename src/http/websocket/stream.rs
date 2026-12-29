// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A connection as a stream of the messages for the client.

use std::{
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::stream::Stream;
use graphql_turbo_value::json;
use pin_project_lite::pin_project;

use super::{
    Protocols, WebSocketOptions, WsMessage,
    connection::Connection,
    message::{ClientMessage, Received, read},
};
use crate::{Data, Executor, runtime::Runtime};

pin_project! {
    /// A GraphQL connection over websocket.
    ///
    /// # References
    ///
    /// - [subscriptions-transport-ws](https://github.com/apollographql/subscriptions-transport-ws/blob/master/PROTOCOL.md)
    /// - [graphql-ws](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md)
    pub struct WebSocket<S: Stream> {
        #[pin]
        stream: S,
        parse: fn(S::Item, usize) -> Received,
        connection: Connection,
    }
}

impl<S: Stream<Item = json::Result<ClientMessage>>> WebSocket<S> {
    /// Create a new websocket from [`ClientMessage`] stream.
    pub fn from_message_stream(executor: impl Executor, stream: S, protocol: Protocols) -> Self {
        WebSocket {
            stream,
            parse: |message, _| message.into(),
            connection: Connection::new(executor.into_any(), protocol, Default::default()),
        }
    }
}

impl<S: Stream> WebSocket<S> {
    /// Create a new websocket from bytes stream.
    pub fn new(executor: impl Executor, stream: S, protocol: Protocols) -> Self
    where
        S::Item: AsRef<[u8]>,
    {
        WebSocket {
            stream,
            parse: |message, max_values| read(message.as_ref(), max_values),
            connection: Connection::new(executor.into_any(), protocol, Default::default()),
        }
    }

    /// The stream of the messages of the client, for a transport that sends with
    /// the same object.
    pub fn stream_mut(self: Pin<&mut Self>) -> Pin<&mut S> {
        self.project().stream
    }

    /// Specify a connection data.
    ///
    /// This data usually comes from HTTP requests.
    /// The data that [`on_connection_init`](WebSocketOptions::on_connection_init) returns is
    /// added to it, and takes the place of what has the same type.
    #[must_use]
    pub fn connection_data(mut self, data: Data) -> Self {
        self.connection.connection_data = data;
        self
    }

    /// Sets the callbacks and the limits of the operations, and the times that
    /// [`start_timers`](Self::start_timers) uses. The defaults are those of the
    /// [`WebSocketOptions`].
    ///
    /// What is for a request or for a socket does nothing here, as this has neither: the
    /// origin, the sizes of a frame and of a buffer, the time for a client that takes
    /// nothing, and the shutdown. A [`WebSocketConnection`] has all of them.
    #[must_use]
    pub fn options(mut self, options: &WebSocketOptions) -> Self {
        self.connection.options = options.clone();
        self
    }

    /// Starts the [`connection_init_timeout`](WebSocketOptions::connection_init_timeout) and
    /// the [`keepalive_interval`](WebSocketOptions::keepalive_interval) of the options that
    /// were set before. Without them a client can hold a connection that does nothing.
    ///
    /// With the older `graphql-ws` protocol no client answers to what keeps the connection
    /// alive, so only a [`WebSocketConnection`], which can send ping frames, closes one whose
    /// client is gone.
    #[must_use]
    pub fn start_timers(mut self, runtime: &Runtime) -> Self {
        self.connection.start(runtime.timer.clone());
        self
    }

    /// Sets how many values a message of the client has, as
    /// [`RequestOptions::max_json_values`](crate::http::RequestOptions::max_json_values)
    /// does for a body, and with the same default. The connection is closed with the code
    /// 1009 when one has more.
    #[must_use]
    pub fn max_json_values(mut self, max: usize) -> Self {
        self.connection.max_json_values = max;
        self
    }
}

impl<S: Stream> Stream for WebSocket<S> {
    type Item = WsMessage;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        let mut this = self.project();
        let parse = *this.parse;
        let max_values = this.connection.max_json_values;
        this.connection.poll(
            &mut |cx| {
                this.stream
                    .as_mut()
                    .poll_next(cx)
                    .map(|item| item.map(|item| parse(item, max_values)))
            },
            cx,
        )
    }
}
