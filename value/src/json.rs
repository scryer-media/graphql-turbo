// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! JSON as this crate reads and writes it.
//!
//! It is read with `sonic-rs` when that feature is enabled, and with
//! `serde_json` otherwise. Which of them it is makes no difference to what is
//! accepted, to the values, or to the text of an error.
//!
//! What is read may be at most [`MAX_DEPTH`] lists and objects deep and
//! [`MAX_LEN`] bytes long.

mod check;
mod limits;

use std::fmt;

pub(crate) use check::check;
use limits::check_limits;
#[doc(hidden)]
pub use limits::{Limited, Refused, has_more_values};
use serde_core::{Deserialize, Deserializer, Serialize, de::Visitor};

use crate::{ConstValue, escape};

/// How many lists and objects may be inside each other in JSON that is read.
pub const MAX_DEPTH: usize = 127;

/// How many bytes of JSON may be read at once.
pub const MAX_LEN: usize = u32::MAX as usize;

/// What can go wrong with JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// It is not JSON.
    Syntax,
    /// It ends in the middle of a value.
    UnexpectedEnd,
    /// More than [`MAX_DEPTH`] lists and objects are inside each other.
    TooDeep,
    /// It has more than [`MAX_LEN`] bytes.
    TooLong,
    /// It has a number that is too big for an `f64`.
    NumberOutOfRange,
    /// It is JSON, but not of the type that is read: for example a field is
    /// missing, or a string is where a number should be.
    Structure,
    /// The value cannot be written as JSON: for example a map has keys that are
    /// neither strings nor numbers, or a cursor has a float that is not finite.
    Unwritable,
}

/// JSON that could not be read, or a value that could not be written as JSON.
///
/// It never holds any of the text or the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    line: usize,
    column: usize,
}

/// An alias for `Result<T, Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// What went wrong.
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The line where it went wrong, counted from 1, or 0 when there is no such
    /// place.
    ///
    /// For [`ErrorKind::Structure`] this is where the JSON library noticed,
    /// which is at the end of the value or some way after it.
    #[must_use]
    pub fn line(&self) -> usize {
        self.line
    }

    /// The byte in the line where it went wrong, counted from 1. See
    /// [`Error::line`].
    #[must_use]
    pub fn column(&self) -> usize {
        self.column
    }

    fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            line: 0,
            column: 0,
        }
    }

    fn at(kind: ErrorKind, json: &[u8], at: usize) -> Self {
        let before = json.get(..at).unwrap_or(json);
        let start = before
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1);
        Self {
            kind,
            line: 1 + before.iter().filter(|byte| **byte == b'\n').count(),
            column: before.len() - start + 1,
        }
    }

    /// Why a library refused `json`. Libraries put parts of the text in their
    /// errors, and each has its own names for what can be wrong.
    #[cold]
    fn refused(json: &[u8], line: usize, column: usize) -> Self {
        check(json).err().unwrap_or(Self {
            kind: ErrorKind::Structure,
            line,
            column,
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            ErrorKind::Syntax => "invalid JSON",
            ErrorKind::UnexpectedEnd => "unexpected end of JSON",
            ErrorKind::TooDeep => "JSON is nested too deep",
            ErrorKind::NumberOutOfRange => "JSON number is out of range",
            ErrorKind::TooLong => return f.write_str("JSON is too long"),
            // Where depends on the library.
            ErrorKind::Structure => {
                return f.write_str("JSON does not have the expected structure");
            }
            ErrorKind::Unwritable => return f.write_str("value cannot be written as JSON"),
        };
        write!(f, "{what} at line {} column {}", self.line, self.column)
    }
}

impl std::error::Error for Error {}

/// Whether JSON of this length may be read.
#[doc(hidden)]
pub fn check_len(len: usize) -> Result<()> {
    if len > MAX_LEN {
        return Err(Error::new(ErrorKind::TooLong));
    }
    Ok(())
}

/// The JSON library: `sonic-rs`.
#[cfg(all(
    feature = "sonic-rs",
    not(target_arch = "x86"),
    any(target_pointer_width = "64", not(feature = "serde_json"))
))]
mod engine {
    pub use sonic_rs::{Error, from_str, to_string, to_vec, to_writer};

    pub fn deserializer(json: &[u8]) -> sonic_rs::Deserializer<sonic_rs::Read<'_>> {
        sonic_rs::Deserializer::from_slice(json)
    }

    /// It does not look again whether the text is UTF-8.
    pub fn text_deserializer(json: &str) -> sonic_rs::Deserializer<sonic_rs::Read<'_>> {
        sonic_rs::Deserializer::from_str(json)
    }
}

/// The JSON library: `serde_json`.
#[cfg(not(all(
    feature = "sonic-rs",
    not(target_arch = "x86"),
    any(target_pointer_width = "64", not(feature = "serde_json"))
)))]
mod engine {
    pub use serde_json::{Error, from_str, to_string, to_vec, to_writer};

    pub fn deserializer(json: &[u8]) -> serde_json::Deserializer<serde_json::de::SliceRead<'_>> {
        serde_json::Deserializer::from_slice(json)
    }

    /// It does not look again whether the text is UTF-8.
    pub fn text_deserializer(json: &str) -> serde_json::Deserializer<serde_json::de::StrRead<'_>> {
        serde_json::Deserializer::from_str(json)
    }
}

/// Reads a value from the bytes of a JSON text.
///
/// # Errors
///
/// When the text is not JSON or not a `T`.
pub fn from_slice<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T> {
    // Once for all of it, and not again for each string. A library may not look
    // at strings that nothing reads.
    read_text(Limited::with_any_values(json)?.text())
}

/// Reads a value from a JSON text.
///
/// # Errors
///
/// When the text is not JSON or not a `T`.
pub fn from_str<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T> {
    check_limits(json.as_bytes())?;
    read_text(json)
}

/// [`from_str`] for what is within the limits.
fn read_text<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T> {
    engine::from_str(json).map_err(|err| read_error(&err, json.as_bytes()))
}

/// [`from_str_with`] for bytes.
///
/// # Errors
///
/// Those of [`from_str_with`], and when the bytes are not UTF-8.
pub fn from_slice_with<'a, V: Visitor<'a>>(json: &'a [u8], visitor: V) -> Result<V::Value> {
    Limited::with_any_values(json)?.read(visitor)
}

/// Reads a JSON object or list with a visitor, for a value that is read by what is
/// only known at run time.
///
/// # Errors
///
/// When the text is not JSON, or the visitor returns an error. That loses its
/// message, as every error does.
pub fn from_str_with<'a, V: Visitor<'a>>(json: &'a str, visitor: V) -> Result<V::Value> {
    check_limits(json.as_bytes())?;
    read_with(json, visitor)
}

/// [`from_str_with`] for what is within the limits.
fn read_with<'a, V: Visitor<'a>>(json: &'a str, visitor: V) -> Result<V::Value> {
    let mut deserializer = engine::text_deserializer(json);
    deserializer
        .deserialize_any(visitor)
        .and_then(|value| deserializer.end().map(|()| value))
        .map_err(|err| read_error(&err, json.as_bytes()))
}

/// Hands the value that a JSON text starts with to a visitor.
pub(crate) fn visit<'a, V: Visitor<'a>>(json: &'a [u8], visitor: V) -> Result<V::Value> {
    check_limits(json)?;
    engine::deserializer(json)
        .deserialize_any(visitor)
        .map_err(|err| read_error(&err, json))
}

// Not generic, so it is there once.
#[cold]
#[inline(never)]
fn read_error(err: &engine::Error, json: &[u8]) -> Error {
    Error::refused(json, err.line(), err.column())
}

/// The JSON of any value, as bytes.
///
/// For a [`ConstValue`], [`ConstValue::write_json`] is faster.
///
/// # Errors
///
/// When the value has something in it that JSON has not, such as a float that is
/// infinite or not a number.
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    check_writable(value)?;
    engine::to_vec(value).map_err(|_| Error::new(ErrorKind::Unwritable))
}

/// The libraries write `null` for a float that JSON has no text for, and all that there is
/// also if there is no room for it.
fn check_writable<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    if crate::finite::can_be_written(value) {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::Unwritable))
    }
}

/// Appends the JSON of any value. After an error there may be a part of it, but nothing if
/// there is no room for it: that is known before any of it is written.
#[doc(hidden)]
pub fn append<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) -> Result<()> {
    check_writable(value)?;
    engine::to_writer(out, value).map_err(|_| Error::new(ErrorKind::Unwritable))
}

/// The JSON of any value.
///
/// # Errors
///
/// When the value has something in it that JSON has not, such as a float that is
/// infinite or not a number.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    check_writable(value)?;
    engine::to_string(value).map_err(|_| Error::new(ErrorKind::Unwritable))
}

/// Writes a string, with quotes and escapes.
#[doc(hidden)]
pub fn write_str(out: &mut Vec<u8>, value: &str) {
    escape::write_string(out, value);
}

/// How long a string is with its quotes and escapes.
#[doc(hidden)]
#[must_use]
pub fn str_len(value: &str) -> usize {
    escape::string_len(value)
}

/// How long an integer is.
#[doc(hidden)]
#[must_use]
pub fn uint_len(value: u64) -> usize {
    value.checked_ilog10().map_or(1, |tens| tens as usize + 1)
}

/// Writes JSON as it is.
#[inline]
pub(crate) fn write_raw(out: &mut Vec<u8>, json: &[u8]) {
    // Such as a bracket. Copying it as a slice is a call of `memcpy` wherever the
    // compiler does not see how long it is.
    if let [byte] = json {
        out.push(*byte);
    } else {
        escape::append(out, json);
    }
}

/// Writes an integer.
pub(crate) fn write_int(out: &mut Vec<u8>, value: i64) {
    match u64::try_from(value) {
        Ok(value) => write_uint(out, value),
        Err(_) => escape::append_negative(out, value),
    }
}

/// Writes an integer without a sign.
#[doc(hidden)]
pub fn write_uint(out: &mut Vec<u8>, value: u64) {
    escape::append_uint(out, value);
}

/// The text of a number between 10 and 9,999, and how much of it counts.
#[inline(always)]
pub(crate) fn few_digits(value: u32) -> ([u8; 4], usize) {
    // All four digits are made at once, and the zeros before the first one that
    // counts are shifted out.
    let digits = [value / 1000, value / 100 % 10, value / 10 % 10, value % 10];
    let digits = u32::from_le_bytes(digits.map(|digit| b'0' + digit as u8));
    let zeros = u32::from(value < 1000) + u32::from(value < 100);
    ((digits >> (8 * zeros)).to_le_bytes(), 4 - zeros as usize)
}

/// Writes a float that is finite.
pub(crate) fn write_float(out: &mut Vec<u8>, value: f64) {
    write_raw(out, zmij::Buffer::new().format_finite(value).as_bytes());
}

/// Writes a list.
#[doc(hidden)]
pub fn write_list<T>(
    out: &mut Vec<u8>,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut Vec<u8>, T),
) {
    out.push(b'[');
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        write(out, item);
    }
    out.push(b']');
}

/// Writes an object.
#[doc(hidden)]
pub fn write_object<'a, K: AsRef<str>>(
    out: &mut Vec<u8>,
    fields: impl IntoIterator<Item = (K, &'a ConstValue)>,
) {
    out.push(b'{');
    for (idx, (name, value)) in fields.into_iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        write_str(out, name.as_ref());
        out.push(b':');
        value.write_json(out);
    }
    out.push(b'}');
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::{Name, Number};

    fn read(json: &str) -> Result<ConstValue> {
        let value = from_str(json);
        assert_eq!(value, from_slice(json.as_bytes()), "{json}");
        value
    }

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Point {
        x: i32,
    }

    #[test]
    fn lengths_are_those_of_what_is_written() {
        // Each character that is escaped, and some that are not, at any place.
        let all: String = ('\0'..='\u{ff}').collect();
        let mut texts = vec![all, "\0".repeat(900), "\"\\".repeat(40), "é€😀".repeat(9)];
        for len in 0..=70 {
            let mut text = "a".repeat(len);
            texts.push(text.clone());
            text.push('\n');
            texts.push(text.clone() + "b\u{1}c");
        }
        for text in texts {
            let mut out = Vec::new();
            write_str(&mut out, &text);
            assert_eq!(str_len(&text), out.len(), "{text:?}");
            let value = ConstValue::Object([(Name::new("a"), text.into())].into_iter().collect());
            assert_eq!(value.json_len(), to_string(&value).unwrap().len());
        }
        for number in [0, 9, 10, 99, 100, 999, 1000, u64::MAX] {
            assert_eq!(uint_len(number), number.to_string().len());
        }
    }

    /// Room is asked for before a value is made, and never for more than it takes.
    #[test]
    fn what_there_is_no_room_for_is_not_made() {
        use crate::room::within;

        #[derive(Serialize)]
        enum Shape {
            Unit,
            Tuple(i32, bool),
            Struct { a: &'static str },
        }

        #[derive(Serialize)]
        struct Endless(#[serde(serialize_with = "endless")] ());

        fn endless<S: serde::Serializer>(_: &(), serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(std::iter::repeat_n((), usize::MAX))
        }

        let value = (
            [Shape::Unit, Shape::Tuple(1, true), Shape::Struct { a: "x" }],
            BTreeMap::from([("1", "one"), ("2", "\n")]),
            (Some(1.5), None::<()>, Point { x: 7 }, Vec::<i32>::new()),
            Number::from(12345),
        );
        let mut json = Vec::new();
        append(&mut json, &value).unwrap();
        let written = within(json.len(), || append(&mut Vec::new(), &value).is_ok());
        assert_eq!(written, Some(true));
        let made = within(json.len(), || crate::to_value(&value).is_ok());
        assert_eq!(made, Some(true));

        let mut out = Vec::new();
        assert!(within(1_000, || append(&mut out, &Endless(())).is_ok()).is_none());
        assert_eq!(out, b"");
        assert!(within(1_000, || crate::to_value(&Endless(())).is_ok()).is_none());
    }

    #[test]
    fn errors_say_what_and_where() {
        for (json, kind, text) in [
            (
                "",
                ErrorKind::UnexpectedEnd,
                "unexpected end of JSON at line 1 column 1",
            ),
            (
                "{\"a\": [1,\n 2",
                ErrorKind::UnexpectedEnd,
                "unexpected end of JSON at line 2 column 3",
            ),
            (
                "{\n\"secret\": secret}",
                ErrorKind::Syntax,
                "invalid JSON at line 2 column 11",
            ),
            ("[1,]", ErrorKind::Syntax, "invalid JSON at line 1 column 4"),
            (
                "[1] 2",
                ErrorKind::Syntax,
                "invalid JSON at line 1 column 5",
            ),
            (
                "[1, -2e999]",
                ErrorKind::NumberOutOfRange,
                "JSON number is out of range at line 1 column 5",
            ),
        ] {
            let err = read(json).unwrap_err();
            assert_eq!(err.kind(), kind, "{json}");
            assert_eq!(err.to_string(), text, "{json}");
        }

        for json in ["\"secret\"", "{\"x\":\"secret\"}", "{\"secret\":1}"] {
            let err = from_str::<Point>(json).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Structure, "{json}");
            assert_eq!(err.to_string(), "JSON does not have the expected structure");
            assert!(!format!("{err:?}").contains("secret"));
        }
    }

    #[test]
    fn negative_zero_is_read_as_zero() {
        // `sonic-rs` has one float for all of these.
        for json in ["-0", "-0.0", "-0e5", "-0.000E-3", "0.0"] {
            let ConstValue::Number(number) = read(json).unwrap() else {
                panic!("{json}");
            };
            assert_eq!(number.as_f64().map(f64::to_bits), Some(0), "{json}");
            assert_eq!(number.to_string(), "0.0", "{json}");
            assert_eq!(number.as_i64(), Some(0), "{json}");
            assert_eq!(number.as_u64(), Some(0), "{json}");
            assert!(!number.is_f64(), "{json}");
            assert_eq!(Some(number), Number::from_f64(-0.0), "{json}");
            assert_ne!(number, Number::from(0), "{json}");
        }
        assert_eq!(read("0").unwrap(), ConstValue::from(0));
        // As text of GraphQL they are what they look like.
        for (text, integer) in [("-0", Some(0)), ("0.0", None), ("-0.0", None)] {
            assert_eq!(text.parse::<Number>().unwrap().as_i64(), integer);
        }
        // It can still be written.
        assert_eq!(to_string(&ConstValue::from_f64(-0.0)).unwrap(), "-0.0");
    }

    #[test]
    fn depth_has_a_limit() {
        let lists = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let objects = |depth: usize| format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
        for deep in [lists, objects] {
            assert!(read(&deep(MAX_DEPTH)).is_ok());
            let err = read(&deep(MAX_DEPTH + 1)).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::TooDeep);
            // Also in what nothing reads.
            let ignored = |depth| format!("{{\"x\":1,\"y\":{}}}", deep(depth));
            assert!(from_str::<Point>(&ignored(MAX_DEPTH - 1)).is_ok());
            assert_eq!(
                from_str::<Point>(&ignored(MAX_DEPTH)).unwrap_err().kind(),
                ErrorKind::TooDeep
            );
        }
        let err = read(&lists(MAX_DEPTH + 1)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "JSON is nested too deep at line 1 column 128"
        );

        // Many brackets are not a problem, nor are those in strings.
        let wide = format!("[{}[]]", "[],{},".repeat(1000));
        assert!(read(&wide).is_ok());
        let text = format!("[\"\\\"{}\"]", "[{".repeat(1000));
        assert!(read(&text).is_ok());
        // What comes first is what is wrong.
        let err = read(&format!("[x{}", "[".repeat(1000))).unwrap_err();
        assert_eq!(err.to_string(), "invalid JSON at line 1 column 2");
    }

    /// Also in what nothing reads, which `serde_json` does not look at.
    #[test]
    fn what_is_not_utf_8_is_not_json() {
        type Case = (&'static [u8], ErrorKind, usize);
        let cases: [Case; 8] = [
            // In a string.
            (b"{\"x\":1,\"y\":\"secret\xff\"}", ErrorKind::Syntax, 19),
            // A surrogate, and a character with more bytes than it needs.
            (b"{\"x\":1,\"y\":\"\xed\xa0\x80\"}", ErrorKind::Syntax, 13),
            (b"{\"x\":1,\"y\":\"\xc0\xaf\"}", ErrorKind::Syntax, 13),
            // In a key.
            (b"{\"x\":1,\"secret\xff\":2}", ErrorKind::Syntax, 15),
            // Between two tokens, and after the last one.
            (b"{\"x\":1,\xff\"y\":2}", ErrorKind::Syntax, 8),
            (b"{\"x\":\xff1}", ErrorKind::Syntax, 6),
            (b"{\"x\":1}\xff", ErrorKind::Syntax, 8),
            // A character that is cut off.
            (b"{\"x\":1,\"y\":\"\xe2\x82", ErrorKind::UnexpectedEnd, 15),
        ];
        for (json, kind, column) in cases {
            let name = json.escape_ascii();
            let errors = [
                from_slice::<Point>(json).unwrap_err(),
                from_slice::<ConstValue>(json).unwrap_err(),
                Limited::with_any_values(json).err().unwrap(),
                match Limited::from_slice(json, 100) {
                    Err(Refused::Json(err)) => err,
                    _ => panic!("{name}"),
                },
            ];
            for err in errors {
                assert_eq!(
                    (err.kind(), err.line(), err.column()),
                    (kind, 1, column),
                    "{name}"
                );
                assert!(!format!("{err:?} {err}").contains("secret"), "{name}");
            }
        }
    }

    /// Wherever it is in the blocks that are looked at at once.
    #[test]
    fn what_is_not_utf_8_is_found_at_every_place() {
        // What is there, and which of its bytes is wrong: the first of a character that
        // is not one.
        let bad: [(&[u8], usize); 16] = [
            // Each byte of a character left out or another one.
            (b"\xc3", 0),
            (b"\xc3(", 0),
            (b"\xe2\x82", 0),
            (b"\xe2(\xac", 0),
            (b"\xe2\x82(", 0),
            (b"\xf0\x9f\x98", 0),
            (b"\xf0(\x98\x80", 0),
            (b"\xf0\x9f(\x80", 0),
            (b"\xf0\x9f\x98(", 0),
            // One that nothing begins, after one that is right.
            ("é".as_bytes(), usize::MAX),
            (b"\xc3\xa9\xa9", 2),
            // More bytes than it needs, a surrogate, and past the last character.
            (b"\xc1\x81", 0),
            (b"\xe0\x80\xaf", 0),
            (b"\xf0\x80\x80\xaf", 0),
            (b"\xed\xb0\x80", 0),
            (b"\xf4\x90\x80\x80", 0),
        ];
        let edges = [0, 16, 32, 64, 192, 384].map(|edge: usize| edge.saturating_sub(16)..edge + 4);
        for before in edges.into_iter().flatten() {
            for (bytes, wrong) in bad {
                let long = "b".repeat(200);
                let (pad, space) = ("a".repeat(before), " ".repeat(before));
                // In a string, in a key and between two tokens.
                let texts = [
                    (format!("[\"{pad}"), format!("{long}\"]")),
                    (format!("{{\"{pad}"), format!("{long}\":1}}")),
                    (format!("[1{space}"), format!(",\"{long}\"]")),
                ];
                for (at, (start, end)) in texts.iter().enumerate() {
                    let json = [start.as_bytes(), bytes, end.as_bytes()].concat();
                    let name = json.escape_ascii();
                    let expected = match (wrong, at) {
                        (usize::MAX, 0 | 1) => None,
                        // Nothing but a token can be there.
                        (_, 2) => Some(start.len() + 1),
                        _ => Some(start.len() + wrong + 1),
                    };
                    for err in [
                        from_slice::<ConstValue>(&json).err(),
                        Limited::with_any_values(&json).err(),
                        match Limited::from_slice(&json, 100) {
                            Ok(text) => {
                                assert_eq!(text.text().as_bytes(), json);
                                None
                            }
                            Err(Refused::Json(err)) => Some(err),
                            Err(Refused::TooManyValues) => panic!("{name}"),
                        },
                    ] {
                        if bytes == "é".as_bytes() && at == 2 {
                            // It is text, so only who reads it finds that it is no JSON.
                            assert!(err.is_none_or(|err| err.column == start.len() + 1));
                            continue;
                        }
                        let found = err.map(|err| (err.kind, err.line, err.column));
                        let expected = expected.map(|column| (ErrorKind::Syntax, 1, column));
                        assert_eq!(found, expected, "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn length_has_a_limit() {
        assert!(check_len(MAX_LEN).is_ok());
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            check_len(MAX_LEN + 1).unwrap_err().to_string(),
            "JSON is too long"
        );
    }

    /// What is valid, and what is not, by RFC 8259.
    #[test]
    fn the_library_and_the_check_agree() {
        let valid: &[&[u8]] = &[
            b"null",
            b" [ ] ",
            b"\t{\r\n}",
            b"[true,false,null]",
            b"{\"a\":{\"b\":[1,2,{}]},\"c\":[]}",
            b"\"\\\"\\\\\\/\\b\\f\\n\\r\\t\\u00e9\\ud83d\\ude00\"",
            "\"é\u{7f}\u{ffff}\"".as_bytes(),
            b"[0,-1,0.5,1e5,1E+5,1e-5,-0]",
            b"1e-999",
        ];
        let invalid: &[&[u8]] = &[
            b"",
            b" ",
            b"nul",
            b"nulL",
            b"tru]",
            b"[",
            b"]",
            b"[1",
            b"[1 2]",
            b"[,1]",
            b"[1,]",
            b"[1}",
            b"{\"a\":1]",
            b"{",
            b"{\"a\"",
            b"{\"a\":",
            b"{\"a\" 1}",
            b"{\"a\":1,}",
            b"{,}",
            b"{a:1}",
            b"{1:1}",
            b"01",
            b"-",
            b"+1",
            b"1.",
            b".5",
            b"1e",
            b"1e+",
            b"-a",
            b"1a",
            b"1e999",
            b"-1e999",
            b"NaN",
            b"\"",
            b"\"a",
            b"\"\n\"",
            b"\"\x00\"",
            b"\"\\x\"",
            b"\"\\",
            b"\"\\u12\"",
            b"\"\\u12g4\"",
            b"\"\\ud800\"",
            b"\"\\ud800\\n\"",
            b"\"\\ud800\\u0041\"",
            b"\"\\udc00\"",
            b"\"\xff\"",
            b"\"\xc3\"",
            b"\"\xed\xa0\x80\"",
            b"1 1",
            b"1\xff",
            b"\xef\xbb\xbf1",
            b"/**/1",
        ];
        for json in valid {
            let name = String::from_utf8_lossy(json);
            assert_eq!(check(json), Ok(()), "{name}");
            assert!(from_slice::<ConstValue>(json).is_ok(), "{name}");
        }
        for json in invalid {
            let name = String::from_utf8_lossy(json);
            let expected = check(json).unwrap_err();
            assert_ne!(expected.kind(), ErrorKind::Structure, "{name}");
            assert_eq!(from_slice::<ConstValue>(json), Err(expected), "{name}");
        }
    }

    #[test]
    fn the_start_of_json_ends_too_early() {
        let json = r#"{"a":[1.5e3,true,"\u00e9\ud83d\ude00é"],"b":{"c":-0}}"#;
        for end in 0..json.len() {
            let err = from_slice::<ConstValue>(&json.as_bytes()[..end]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::UnexpectedEnd, "{end}");
            assert_eq!((err.line(), err.column()), (1, end + 1));
        }
    }

    #[test]
    fn values_are_written() {
        assert_eq!(to_string(&Point { x: -1 }).unwrap(), "{\"x\":-1}");
        assert_eq!(to_vec(&Point { x: -1 }).unwrap(), b"{\"x\":-1}");
        assert_eq!(to_string(&[1.5, 1e300]).unwrap(), "[1.5,1e+300]");
        for float in [f64::NAN, f64::INFINITY] {
            let value = [Some(float), None];
            assert_eq!(to_string(&value).unwrap_err().kind(), ErrorKind::Unwritable);
            assert_eq!(to_vec(&value).unwrap_err().kind(), ErrorKind::Unwritable);
        }
        assert_eq!(to_string(&HashMap::from([(1, 2)])).unwrap(), "{\"1\":2}");
        let err = to_string(&BTreeMap::from([(vec![1], 2)])).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Unwritable);
        assert_eq!(err.to_string(), "value cannot be written as JSON");

        // The two ways to write a value.
        let value = ConstValue::Object(
            [
                ("max", ConstValue::from(u64::MAX)),
                ("min", ConstValue::from(i64::MIN)),
                ("float", ConstValue::from_f64(1e16).unwrap()),
                ("bytes", ConstValue::Binary(vec![0, 7, 255].into())),
                ("list", ConstValue::List(vec![ConstValue::Null])),
                ("enum", ConstValue::Enum(Name::new("A"))),
            ]
            .map(|(name, value)| (Name::new(name), value))
            .into_iter()
            .collect(),
        );
        let mut out = Vec::new();
        value.write_json(&mut out);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text,
            concat!(
                r#"{"max":18446744073709551615,"min":-9223372036854775808,"#,
                r#""float":1e+16,"bytes":[0,7,255],"list":[null],"enum":"A"}"#
            )
        );
        assert_eq!(to_string(&value).unwrap(), text);
    }

    #[test]
    fn integers_of_any_length_are_written() {
        let unsigned = |number: u64| {
            // What is there already stays.
            let mut out = b"[".to_vec();
            write_uint(&mut out, number);
            String::from_utf8(out).unwrap()
        };
        for number in 0..=10_100 {
            assert_eq!(unsigned(number), format!("[{number}"));
        }
        assert_eq!(unsigned(i64::MAX as u64 + 1), "[9223372036854775808");
        assert_eq!(unsigned(u64::MAX), "[18446744073709551615");
        for (number, text) in [
            (0, "0"),
            (9, "9"),
            (10, "10"),
            (-1, "-1"),
            (-10, "-10"),
            (i64::MAX, "9223372036854775807"),
            (i64::MIN, "-9223372036854775808"),
        ] {
            let mut out = Vec::new();
            write_int(&mut out, number);
            assert_eq!(String::from_utf8(out).unwrap(), text);
        }
    }

    #[test]
    fn numbers_are_read_as_they_are_parsed() {
        for text in [
            "0",
            "-1",
            "9223372036854775808",
            "18446744073709551615",
            "18446744073709551616",
            "-9223372036854775809",
            "0.30000000000000004",
            "2.2250738585072011e-308",
            "1.7976931348623157e308",
            "123456789012345678901234567890.5",
        ] {
            let number: Number = text.parse().unwrap();
            assert_eq!(read(text).unwrap(), ConstValue::Number(number), "{text}");
            assert_eq!(from_str::<Number>(text).unwrap(), number, "{text}");
        }
    }
}
