// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! JSON with `sonic-rs`.

pub use sonic_rs::{Error, from_str, to_string, to_vec, to_writer};

pub fn deserializer(json: &[u8]) -> sonic_rs::Deserializer<sonic_rs::Read<'_>> {
    sonic_rs::Deserializer::from_slice(json)
}

/// It does not look again whether the text is UTF-8.
pub fn text_deserializer(json: &str) -> sonic_rs::Deserializer<sonic_rs::Read<'_>> {
    sonic_rs::Deserializer::from_str(json)
}

/// Whether the text has an escape that is wrong and that the library may not find: in what
/// nothing reads, it takes any four bytes for the digits after a `\u`.
pub fn has_bad_escape(json: &[u8]) -> bool {
    let mut rest = json;
    while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
        rest = rest.get(at + 1..).unwrap_or_default();
        let Some((escaped, after)) = rest.split_first() else {
            return false;
        };
        rest = after;
        if *escaped == b'u' {
            let digits = after.iter().take(4);
            if digits.filter(|byte| byte.is_ascii_hexdigit()).count() < 4 {
                return true;
            }
        }
    }
    false
}
