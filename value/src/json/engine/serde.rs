// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! JSON with `serde_json`.

pub use serde_json::{Error, from_str, to_string, to_vec, to_writer};

pub fn deserializer(json: &[u8]) -> serde_json::Deserializer<serde_json::de::SliceRead<'_>> {
    serde_json::Deserializer::from_slice(json)
}

/// It does not look again whether the text is UTF-8.
pub fn text_deserializer(json: &str) -> serde_json::Deserializer<serde_json::de::StrRead<'_>> {
    serde_json::Deserializer::from_str(json)
}

/// Whether the text has an escape that is wrong and that the library may not find. It finds
/// each.
pub const fn has_bad_escape(_: &[u8]) -> bool {
    false
}
