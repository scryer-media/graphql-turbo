//! The JSON library that requests are read with and responses are written with:
//! `serde_json`, or `sonic-rs` when that feature is enabled.
//!
//! Errors are `serde_json`'s either way, because public functions return them.

use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use serde_json::Result;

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

/// Writes a string of any length, with quotes and escapes.
pub fn write_str(out: &mut Vec<u8>, value: &str) {
    /// `sonic-rs` first makes room for six times the string. For a long one
    /// that is too much memory to keep beside an answer.
    #[cfg(feature = "sonic-rs")]
    const SONIC_MAX: usize = 1024;

    #[cfg(feature = "sonic-rs")]
    if value.len() <= SONIC_MAX {
        // A string always serializes, and memory does not fail to take it.
        let _ = sonic_rs::to_writer(out, value);
        return;
    }
    write_any(out, value);
}

/// Writes any value.
///
/// Always with `serde_json`: its numbers can carry their digits as text and its
/// raw values are text, and only its own serializer knows how to write those.
/// Use this for everything that may have one of them in it.
pub fn write_any<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) {
    // What is written here is made of strings, numbers and values, which all
    // serialize, and memory does not fail to take them.
    let _ = serde_json::to_writer(out, value);
}

/// The JSON of any value. See [`write_any`].
pub fn any_to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value)
}

/// The JSON of a value that has no `serde_json` number or raw value in it.
#[cfg(not(feature = "sonic-rs"))]
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value)
}

/// The JSON of a value that has no `serde_json` number or raw value in it.
#[cfg(feature = "sonic-rs")]
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    sonic_rs::to_string(value).map_err(serde::ser::Error::custom)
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
