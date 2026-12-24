//! How requests are read and responses are written.
//!
//! Requests are read with `serde_json`, or with `sonic-rs` when that feature is
//! enabled. Strings are written by this crate, and other values by
//! `serde_json`.
//!
//! Errors are `serde_json`'s either way, because public functions return them.

use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use serde_json::Result;

use crate::escape;

/// Reads a value from the bytes of a JSON text.
#[cfg(not(feature = "sonic-rs"))]
pub fn from_slice<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T> {
    serde_json::from_slice(json)
}

/// Reads a value from the bytes of a JSON text.
#[cfg(feature = "sonic-rs")]
pub fn from_slice<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T> {
    sonic_rs::from_slice(json).map_err(|err| read_error(&err))
}

/// Reads a value from a JSON text.
#[cfg(not(feature = "sonic-rs"))]
pub fn from_str<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T> {
    serde_json::from_str(json)
}

/// Reads a value from a JSON text.
#[cfg(feature = "sonic-rs")]
pub fn from_str<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T> {
    sonic_rs::from_str(json).map_err(|err| read_error(&err))
}

/// Hands the value that a JSON text starts with to a visitor.
#[cfg(not(feature = "sonic-rs"))]
pub(crate) fn visit<'a, V: Visitor<'a>>(json: &'a [u8], visitor: V) -> Result<V::Value> {
    serde_json::Deserializer::from_slice(json).deserialize_any(visitor)
}

/// Hands the value that a JSON text starts with to a visitor.
#[cfg(feature = "sonic-rs")]
pub(crate) fn visit<'a, V: Visitor<'a>>(json: &'a [u8], visitor: V) -> Result<V::Value> {
    sonic_rs::Deserializer::from_slice(json)
        .deserialize_any(visitor)
        .map_err(|err| read_error(&err))
}

/// Writes a string, with quotes and escapes.
pub fn write_str(out: &mut Vec<u8>, value: &str) {
    escape::write_string(out, value);
}

/// Writes any value.
///
/// With `serde_json`: its numbers can carry their digits as text and its raw
/// values are text, and only its own serializer knows how to write those.
pub fn write_any<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) {
    // What is written here is made of strings, numbers and values, which all
    // serialize, and memory does not fail to take them.
    let _ = serde_json::to_writer(out, value);
}

/// The JSON of any value. See [`write_any`].
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value)
}

/// Says what went wrong and where, but not what was there: the text of a
/// `sonic-rs` error quotes the JSON around the place.
#[cfg(feature = "sonic-rs")]
#[cold]
fn read_error(err: &sonic_rs::Error) -> serde_json::Error {
    use sonic_rs::error::Category;

    let what = match err.classify() {
        Category::Eof => "unexpected end of JSON",
        Category::TypeUnmatched => "JSON does not have the expected structure",
        _ => "invalid JSON",
    };
    // `serde_json` takes the place out of the text again, for `line` and
    // `column`.
    serde::de::Error::custom(format_args!(
        "{what} at line {} column {}",
        err.line(),
        err.column()
    ))
}
