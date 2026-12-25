// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
use graphql_turbo::{
    Value,
    connection::{CursorType, OpaqueCursor},
};
use libfuzzer_sys::fuzz_target;

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// One digit after the other.
fn decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let (mut bits, mut count) = (0_u32, 0);
    for byte in text.bytes() {
        let digit = DIGITS.iter().position(|digit| *digit == byte)?;
        bits = bits << 6 | digit as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    // A single digit is no byte, and what is left over is zero.
    (count < 6 && bits == 0).then_some(bytes)
}

fn encode(bytes: &[u8]) -> String {
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let bits = chunk.iter().enumerate().fold(0, |bits, (at, byte)| {
                bits | u32::from(*byte) << (16 - 8 * at)
            });
            (0..=chunk.len())
                .map(move |at| char::from(DIGITS[(bits >> (18 - 6 * at)) as usize & 63]))
        })
        .collect()
}

fuzz_target!(|data: &[u8]| {
    // As a cursor that a client sends.
    if let Ok(text) = std::str::from_utf8(data) {
        let expected =
            decode(text).and_then(|json| graphql_turbo::json::from_slice::<Value>(&json).ok());
        let cursor = OpaqueCursor::<Value>::decode_cursor(text).ok();
        assert_eq!(cursor.map(|cursor| cursor.0), expected);
    }

    // As the JSON in one.
    let text = encode(data);
    let cursor = OpaqueCursor::<Value>::decode_cursor(&text);
    let expected = graphql_turbo::json::from_slice::<Value>(data);
    assert_eq!(cursor.is_ok(), expected.is_ok());
    if let (Ok(cursor), Ok(expected)) = (cursor, expected) {
        assert_eq!(cursor.0, expected);
        let json = graphql_turbo::json::to_vec(&expected).unwrap();
        assert_eq!(cursor.encode_cursor().unwrap(), encode(&json));
    }
});
