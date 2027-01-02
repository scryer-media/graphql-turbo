// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The library for the JSON that this crate does not read or write itself, `serde_json`. This
//! is the one place that names it for that.

pub use serde_json::{Error, from_str, to_string, to_vec, to_writer};

pub fn deserializer(json: &[u8]) -> serde_json::Deserializer<serde_json::de::SliceRead<'_>> {
    serde_json::Deserializer::from_slice(json)
}

/// It does not look again whether the text is UTF-8.
pub fn text_deserializer(json: &str) -> serde_json::Deserializer<serde_json::de::StrRead<'_>> {
    serde_json::Deserializer::from_str(json)
}
