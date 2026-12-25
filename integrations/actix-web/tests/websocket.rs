//! What a client sends over a WebSocket.

#![cfg(feature = "ws")]

use std::{
    future::poll_fn,
    pin::{Pin, pin},
};

use actix_web::{
    FromRequest, HttpRequest,
    body::MessageBody,
    dev,
    test::TestRequest,
    web::{Bytes, Payload},
};
use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{EmptyMutation, EmptySubscription, Object, Schema, http::RequestOptions};
use graphql_turbo_actix_web::GraphQLSubscription;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

const TEXT: u8 = 1;
const CONTINUATION: u8 = 0;
const CLOSE: u8 = 8;
const LAST: u8 = 0x80;

/// A frame of a client. Its mask is of zeros, which changes nothing.
fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(payload.len()).unwrap().to_be_bytes();
    let head = [kind, 0x80 | 126, length[0], length[1], 0, 0, 0, 0];
    [&head[..], payload].concat()
}

/// The first frame of the answer to what a client sends, which is a short one.
async fn answer(sent: Vec<u8>) -> (u8, String) {
    let sent = stream::iter([Ok(Bytes::from(sent))]).chain(stream::pending());
    let (request, _): (HttpRequest, _) = TestRequest::get()
        .insert_header(("upgrade", "websocket"))
        .insert_header(("connection", "upgrade"))
        .insert_header(("sec-websocket-version", "13"))
        .insert_header(("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="))
        .insert_header(("sec-websocket-protocol", "graphql-transport-ws"))
        .app_data(RequestOptions::default().max_json_size(64 * 1024))
        .to_http_parts();
    let mut payload = dev::Payload::from(Box::pin(sent) as Pin<Box<dyn Stream<Item = _>>>);
    let payload = Payload::from_request(&request, &mut payload).await.unwrap();
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = GraphQLSubscription::new(schema)
        .start(&request, payload)
        .unwrap();
    let mut body = pin!(response.into_body());
    let frame = poll_fn(|cx| body.as_mut().poll_next(cx)).await;
    let Some(Ok(frame)) = frame else {
        panic!("no answer");
    };
    let text = String::from_utf8_lossy(&frame[2..]).into_owned();
    (frame[0] & 15, text)
}

fn in_parts(count: usize) -> Vec<u8> {
    let part = [b' '; 1024];
    let mut sent = frame(TEXT, &part);
    for _ in 1..count {
        sent.extend(frame(CONTINUATION, &part));
    }
    sent.extend(frame(LAST | CONTINUATION, br#"{"type":"connection_init"}"#));
    sent
}

#[actix_rt::test]
async fn a_message_in_parts_has_a_limit() {
    let ack = r#"{"type":"connection_ack"}"#.to_string();
    assert_eq!(answer(in_parts(60)).await, (TEXT, ack));
    let (kind, reason) = answer(in_parts(64)).await;
    assert_eq!(kind, CLOSE, "{reason:?}");
    assert!(reason.ends_with("The message is too large"), "{reason:?}");
}
