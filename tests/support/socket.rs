// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A served WebSocket connection, as the client sees it: a stream of what it is sent.

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{
    future::BoxFuture,
    stream::{BoxStream, Stream, StreamExt},
    task::{FutureObj, Spawn, SpawnError},
};
use graphql_turbo::{
    AnyExecutor, Data, Executor,
    http::{
        RequestHead, ServeWebSocket, WebSocketConnection, WebSocketOptions, WebSocketProtocols,
        WsClosed, WsFrame, WsMessage, WsTransport,
    },
    runtime::{Runtime, Timer},
};

/// The client takes each message before the server makes the next one. It answers the ping
/// frames, as a browser does without telling anybody.
///
/// No time passes for the server, and it keeps nothing alive, unless
/// [`start_timers`](Self::start_timers) says so.
pub struct Socket {
    state: State,
    received: Arc<Mutex<Option<WsMessage>>>,
}

enum State {
    /// The first poll serves it.
    New(Box<New>),
    Served(Box<ServeWebSocket<Transport>>),
    Over,
}

struct New {
    executor: AnyExecutor,
    messages: BoxStream<'static, WsFrame>,
    protocol: WebSocketProtocols,
    options: WebSocketOptions,
    data: Data,
    runtime: Option<Runtime>,
}

impl Socket {
    pub fn new<S>(executor: impl Executor, messages: S, protocol: WebSocketProtocols) -> Self
    where
        S: Stream<Item: AsRef<[u8]>> + Send + 'static,
    {
        let frame = |message: S::Item| WsFrame::Message(message.as_ref().to_vec().into());
        Self {
            state: State::New(Box::new(New {
                executor: executor.into_any(),
                messages: messages.map(frame).boxed(),
                protocol,
                options: WebSocketOptions::default(),
                data: Data::default(),
                runtime: None,
            })),
            received: Arc::default(),
        }
    }

    fn set(mut self, set: impl FnOnce(&mut New)) -> Self {
        match &mut self.state {
            State::New(new) => set(new),
            State::Served(_) | State::Over => panic!("it is served already"),
        }
        self
    }

    pub fn options(self, options: &WebSocketOptions) -> Self {
        self.set(|new| new.options = options.clone())
    }

    pub fn connection_data(self, data: Data) -> Self {
        self.set(|new| new.data = data)
    }

    pub fn start_timers(self, runtime: &Runtime) -> Self {
        self.set(|new| new.runtime = Some(runtime.clone()))
    }

    fn serve(new: New, received: Arc<Mutex<Option<WsMessage>>>) -> ServeWebSocket<Transport> {
        let name = new.protocol.sec_websocket_protocol();
        let head = RequestHead::new("GET", "", [("sec-websocket-protocol", name)]);
        let transport = Transport {
            messages: new.messages,
            received,
            has_ping: false,
        };
        let (options, runtime) = match new.runtime {
            Some(runtime) => (new.options, runtime),
            None => (
                new.options.keepalive_interval(None),
                Runtime::new(Still, Still),
            ),
        };
        WebSocketConnection::new(new.executor, options.accept(&head).unwrap())
            .connection_data(new.data)
            .serve(transport, &runtime)
    }
}

impl Stream for Socket {
    type Item = WsMessage;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<WsMessage>> {
        self.state = match std::mem::replace(&mut self.state, State::Over) {
            State::New(new) => State::Served(Box::new(Self::serve(*new, self.received.clone()))),
            state => state,
        };
        let is_over = match &mut self.state {
            State::Served(served) => Pin::new(&mut **served).poll(cx).is_ready(),
            State::New(_) | State::Over => true,
        };
        if is_over {
            self.state = State::Over;
        }
        let received = self.received.lock().unwrap().take();
        match received {
            Some(message) => Poll::Ready(Some(message)),
            None if is_over => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}

struct Transport {
    messages: BoxStream<'static, WsFrame>,
    /// The message that the client did not take yet. It looks whenever this waits.
    received: Arc<Mutex<Option<WsMessage>>>,
    /// Whether the client has to answer a ping frame.
    has_ping: bool,
}

impl Transport {
    fn is_taken(&self) -> Poll<Result<(), WsClosed>> {
        match *self.received.lock().unwrap() {
            Some(_) => Poll::Pending,
            None => Poll::Ready(Ok(())),
        }
    }
}

impl WsTransport for Transport {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsFrame>> {
        if std::mem::take(&mut self.has_ping) {
            return Poll::Ready(Some(WsFrame::Alive));
        }
        self.messages.poll_next_unpin(cx)
    }

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        self.is_taken()
    }

    fn start_send(&mut self, message: WsMessage) -> Result<(), WsClosed> {
        match message {
            WsMessage::Ping => self.has_ping = true,
            message => *self.received.lock().unwrap() = Some(message),
        }
        Ok(())
    }

    fn poll_flush(&mut self, _: &mut Context<'_>) -> Poll<Result<(), WsClosed>> {
        let asks = WsMessage::Text(r#"{"type":"ping"}"#.to_string());
        // That the client took something says that it is there, and this asks for it.
        if *self.received.lock().unwrap() == Some(asks) {
            return Poll::Ready(Ok(()));
        }
        self.is_taken()
    }

    /// Each test looks at whole messages.
    fn takes_parts(&self) -> bool {
        false
    }
}

/// Lets no time pass, and has nothing to spawn.
struct Still;

impl Spawn for Still {
    fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
        Err(SpawnError::shutdown())
    }
}

impl Timer for Still {
    fn delay(&self, _: Duration) -> BoxFuture<'static, ()> {
        Box::pin(std::future::pending())
    }
}
