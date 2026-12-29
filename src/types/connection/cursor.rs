// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    char::ParseCharError,
    convert::Infallible,
    fmt::{self, Display},
    num::{ParseFloatError, ParseIntError},
    ops::{Deref, DerefMut},
    str::ParseBoolError,
};

use serde_core::{Serialize, de::DeserializeOwned};

#[cfg(feature = "resolvers")]
use base64_simd::{AsOut, URL_SAFE_NO_PAD};

#[cfg(feature = "time")]
use crate::{DateTime, DateTimeError, types::ShortText};
use crate::{ID, JsonWriter, Result, resolver_utils::not_finite};
#[cfg(feature = "resolvers")]
use crate::{http::json_values::has_more_values, json, resolver_utils::no_json};

/// Cursor type
///
/// A custom scalar that serializes as a string.
/// <https://relay.dev/graphql/connections.htm#sec-Cursor>
pub trait CursorType: Sized {
    /// Error type for `decode_cursor`.
    type Error: Display;

    /// Decode cursor from string.
    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error>;

    /// Encode cursor to string.
    ///
    /// # Errors
    ///
    /// When there is no text for it. That is an error at the field.
    fn encode_cursor(&self) -> Result<String>;

    /// Writes the cursor into a response, as a string.
    ///
    /// This is for a type that can do so without a `String` of its own. The text
    /// has to be the one of [`encode_cursor`](Self::encode_cursor).
    ///
    /// # Errors
    ///
    /// When `encode_cursor` fails. Nothing may be written then.
    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.string(&self.encode_cursor()?);
        Ok(())
    }
}

macro_rules! cursor_type_int_impl {
    ($($t:ty)*) => {$(
        impl CursorType for $t {
            type Error = ParseIntError;

            fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
                s.parse()
            }

            fn encode_cursor(&self) -> Result<String> {
                Ok(self.to_string())
            }

            fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
                out.display(self);
                Ok(())
            }
        }
    )*}
}

cursor_type_int_impl! { isize i8 i16 i32 i64 i128 usize u8 u16 u32 u64 u128 }

/// Why a cursor is not a float.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FloatCursorError {
    /// It is no number.
    Parse(ParseFloatError),
    /// It is infinite or `NaN`, or too large for the type.
    NotFinite,
}

impl Display for FloatCursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(err) => err.fmt(f),
            Self::NotFinite => f.write_str("not a finite number"),
        }
    }
}

impl std::error::Error for FloatCursorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse(err) => Some(err),
            Self::NotFinite => None,
        }
    }
}

macro_rules! cursor_type_float_impl {
    ($($t:ty)*) => {$(
        /// A float that is infinite or not a number is no cursor: it has no place
        /// in an order.
        impl CursorType for $t {
            type Error = FloatCursorError;

            fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
                match s.parse::<$t>() {
                    Ok(value) if value.is_finite() => Ok(value),
                    Ok(_) => Err(FloatCursorError::NotFinite),
                    Err(err) => Err(FloatCursorError::Parse(err)),
                }
            }

            fn encode_cursor(&self) -> Result<String> {
                if !self.is_finite() {
                    return Err(not_finite("A cursor", f64::from(*self)));
                }
                Ok(self.to_string())
            }

            fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
                if !self.is_finite() {
                    return Err(not_finite("A cursor", f64::from(*self)));
                }
                out.display(self);
                Ok(())
            }
        }
    )*}
}

cursor_type_float_impl! { f32 f64 }

impl CursorType for char {
    type Error = ParseCharError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.to_string())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.string(self.encode_utf8(&mut [0; 4]));
        Ok(())
    }
}

impl CursorType for bool {
    type Error = ParseBoolError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.to_string())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.display(self);
        Ok(())
    }
}

impl CursorType for String {
    type Error = Infallible;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        Ok(s.to_string())
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.clone())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.string(self);
        Ok(())
    }
}

impl CursorType for ID {
    type Error = Infallible;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        Ok(s.to_string().into())
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.to_string())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.string(self);
        Ok(())
    }
}

#[cfg(feature = "chrono")]
impl CursorType for chrono::DateTime<chrono::Utc> {
    type Error = chrono::ParseError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        // Only a year that RFC 3339 does not have is written with a sign.
        if s.starts_with(['+', '-']) {
            return s.parse();
        }
        Ok(chrono::DateTime::parse_from_rfc3339(s)?.with_timezone::<chrono::Utc>(&chrono::Utc {}))
    }

    fn encode_cursor(&self) -> Result<String> {
        // Six digits, unless there are more to keep.
        let digits = match self.timestamp_subsec_nanos() % 1000 {
            0 => chrono::SecondsFormat::Micros,
            _ => chrono::SecondsFormat::Nanos,
        };
        Ok(self.to_rfc3339_opts(digits, true))
    }
}

/// The instant in UTC, with six digits after the point, or nine if there are more to keep.
/// A year has to have four digits.
#[cfg(feature = "time")]
impl CursorType for time::OffsetDateTime {
    type Error = DateTimeError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        DateTime::parse(s)?.try_into()
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(time_cursor(*self)?.bare().ok_or(fmt::Error)?.to_owned())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.raw(time_cursor(*self)?.as_str().ok_or(fmt::Error)?);
        Ok(())
    }
}

/// The same text as that of an `OffsetDateTime`.
#[cfg(feature = "time")]
impl CursorType for time::UtcDateTime {
    type Error = DateTimeError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        DateTime::parse(s)?.try_into()
    }

    fn encode_cursor(&self) -> Result<String> {
        time::OffsetDateTime::from(*self).encode_cursor()
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        time::OffsetDateTime::from(*self).write_cursor(out)
    }
}

/// The same text as that of an `OffsetDateTime`.
#[cfg(feature = "time")]
impl CursorType for time::Timestamp {
    type Error = DateTimeError;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        DateTime::parse(s)?.try_into()
    }

    fn encode_cursor(&self) -> Result<String> {
        self.to_utc().encode_cursor()
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        self.to_utc().write_cursor(out)
    }
}

#[cfg(feature = "time")]
fn time_cursor(time: time::OffsetDateTime) -> Result<ShortText> {
    let utc = time
        .checked_to_offset(time::UtcOffset::UTC)
        .ok_or(DateTimeError::OutOfRange)?;
    let year = u32::try_from(utc.year()).map_err(|_| DateTimeError::OutOfRange)?;
    let mut text = ShortText::new();
    text.year_month_day(year, u8::from(utc.month()).into(), utc.day().into());
    text.push(b'T');
    let (hour, minute, second, nanos) = utc.to_hms_nano();
    text.hour_minute_second(hour.into(), minute.into(), second.into(), 0);
    text.long_fraction(nanos);
    text.push(b'Z');
    Ok(text)
}

#[cfg(feature = "jiff")]
impl CursorType for jiff::Timestamp {
    type Error = jiff::Error;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.to_string())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.display(self);
        Ok(())
    }
}

#[cfg(feature = "uuid")]
impl CursorType for uuid::Uuid {
    type Error = uuid::Error;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> Result<String> {
        Ok(self.to_string())
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        out.display(self);
        Ok(())
    }
}

/// Why a text is not the one of an [`OpaqueCursor`], before its JSON is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpaqueCursorError {
    /// It is not base64 as the cursors are written.
    Base64,
    /// Its JSON has more values than a cursor may have.
    TooManyValues,
}

impl Display for OpaqueCursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Base64 => "The cursor is not URL-safe base64 without padding.",
            Self::TooManyValues => "The cursor has too many values.",
        })
    }
}

impl std::error::Error for OpaqueCursorError {}

/// An opaque cursor, which has the JSON of a value as base64.
///
/// A value without JSON is an error when the cursor is encoded: for example a
/// float in it that is infinite or not a number, which would not be read back.
///
/// A cursor of a client whose JSON has more than 10,000 values is refused.
pub struct OpaqueCursor<T>(pub T);

impl<T> Deref for OpaqueCursor<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for OpaqueCursor<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// JSON up to this long does not need memory from the heap. Most cursors are an
/// id or a date with a few names around them.
#[cfg(feature = "resolvers")]
const SHORT: usize = 192;

/// How many values the JSON of a cursor has at most, lists and objects included. The
/// text comes from a client, and `[]` takes far more memory than two bytes.
#[cfg(feature = "resolvers")]
const MAX_VALUES: usize = 10_000;

/// How long the text for `SHORT` bytes is.
#[cfg(feature = "resolvers")]
const SHORT_TEXT: usize = SHORT / 3 * 4;

#[cfg(feature = "resolvers")]
impl<T> CursorType for OpaqueCursor<T>
where
    T: Serialize + DeserializeOwned,
{
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn decode_cursor(s: &str) -> std::result::Result<Self, Self::Error> {
        let mut short = [0; SHORT];
        let long;
        let json: &[u8] = if s.len() <= SHORT_TEXT {
            URL_SAFE_NO_PAD
                .decode(s.as_bytes(), short.as_mut_slice().as_out())
                .map_err(|_| OpaqueCursorError::Base64)?
        } else {
            let decoded = URL_SAFE_NO_PAD.decode_to_vec(s);
            long = decoded.map_err(|_| OpaqueCursorError::Base64)?;
            &long
        };
        if has_more_values(json, MAX_VALUES) {
            return Err(OpaqueCursorError::TooManyValues.into());
        }
        Ok(Self(json::from_slice(json)?))
    }

    fn encode_cursor(&self) -> Result<String> {
        let mut json = Vec::new();
        json::append(&mut json, &self.0).map_err(|err| no_json("A cursor", err))?;
        Ok(URL_SAFE_NO_PAD.encode_to_string(json))
    }

    fn write_cursor(&self, out: &mut JsonWriter) -> Result<()> {
        let out = out.text_mut();
        out.push(b'"');
        let start = out.len();
        // The JSON is made where the text goes, as both libraries are quickest at
        // writing to a `Vec`, and then moves out of its way.
        if let Err(err) = json::append(out, &self.0) {
            out.truncate(start - 1);
            return Err(no_json("A cursor", err));
        }
        let mut short = [0; SHORT];
        if let Some(short) = short.get_mut(..out.len() - start) {
            short.copy_from_slice(&out[start..]);
            out.truncate(start);
            URL_SAFE_NO_PAD.encode_append(short, out);
        } else {
            let json = out.split_off(start);
            URL_SAFE_NO_PAD.encode_append(json, out);
        }
        out.push(b'"');
        Ok(())
    }
}

/// The schema has no cursors, only their type.
#[cfg(not(feature = "resolvers"))]
impl<T: Serialize + DeserializeOwned> CursorType for OpaqueCursor<T> {
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn decode_cursor(_s: &str) -> std::result::Result<Self, Self::Error> {
        Err(Box::new(crate::schema_only::schema_only_error()))
    }

    fn encode_cursor(&self) -> Result<String> {
        Err(crate::schema_only::schema_only_error().message.into())
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Position {
        id: u64,
        score: f64,
        name: String,
    }

    #[test]
    fn opaque_cursors_come_back() {
        let position = Position {
            id: u64::MAX,
            score: 0.1,
            name: "a \"name\"".to_string(),
        };
        let cursor = OpaqueCursor(position).encode_cursor().unwrap();
        let OpaqueCursor(position) = OpaqueCursor::<Position>::decode_cursor(&cursor).unwrap();
        assert_eq!(
            position,
            Position {
                id: u64::MAX,
                score: 0.1,
                name: "a \"name\"".to_string(),
            }
        );
    }

    #[test]
    fn a_bad_cursor_is_not_quoted() {
        for text in ["{\"id\":\"secret\"}", "secret"] {
            let cursor = encode(text.as_bytes());
            let err = OpaqueCursor::<Position>::decode_cursor(&cursor)
                .err()
                .unwrap();
            assert!(err.is::<json::Error>());
            assert!(!format!("{err} {err:?}").contains("secret"));
        }
    }

    /// Base64 as RFC 4648 describes it, a few bits at a time.
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    fn encode(data: &[u8]) -> String {
        let mut text = String::new();
        for chunk in data.chunks(3) {
            let mut bytes = [0; 4];
            bytes[1..=chunk.len()].copy_from_slice(chunk);
            let bits = u32::from_be_bytes(bytes);
            for at in 0..=chunk.len() {
                text.push(ALPHABET[(bits >> (18 - 6 * at)) as usize & 63] as char);
            }
        }
        text
    }

    /// `None` for a character that is not in the alphabet, a length that no data
    /// has, and bits after the data that are not zero.
    fn decode(text: &[u8]) -> Option<Vec<u8>> {
        let mut data = Vec::new();
        for chunk in text.chunks(4) {
            let mut bits = 0;
            for (at, char) in chunk.iter().enumerate() {
                let value = ALPHABET.iter().position(|other| other == char)?;
                bits |= (value as u32) << (18 - 6 * at);
            }
            let [_, bytes @ ..] = bits.to_be_bytes();
            let (bytes, rest) = bytes.split_at(chunk.len() - 1);
            if bytes.is_empty() || rest.iter().any(|byte| *byte != 0) {
                return None;
            }
            data.extend_from_slice(bytes);
        }
        Some(data)
    }

    #[test]
    fn base64_is_the_one_of_the_rfc() {
        for (data, text) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("\u{ff}\u{ff}?>", "w7_Dvz8-"),
        ] {
            assert_eq!(encode(data.as_bytes()), text);
            assert_eq!(decode(text.as_bytes()).unwrap(), data.as_bytes());
        }

        let mut seed = 1_u64;
        let mut byte = || {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (seed >> 56) as u8
        };
        for len in 0..=200 {
            let data: Vec<u8> = (0..len).map(|_| byte()).collect();
            let text = encode(&data);
            assert_eq!(URL_SAFE_NO_PAD.encode_to_string(&data), text);
            assert_eq!(URL_SAFE_NO_PAD.decode_to_vec(&text).unwrap(), data);
            // Every byte in every place, also those that are no text. In longer
            // text only some of them, next to those of the alphabet.
            let mut text = text.into_bytes();
            let others: Vec<u8> = match len {
                0..=26 => (0..=u8::MAX).collect(),
                _ => b"\0 +,./:=@A[^_`{\x7f\xad\xff".to_vec(),
            };
            for at in 0..text.len() {
                let char = text[at];
                for &other in &others {
                    text[at] = other;
                    let read = URL_SAFE_NO_PAD.decode_to_vec(&text).ok();
                    assert_eq!(read, decode(&text), "{other} at {at} of {}", text.len());
                }
                text[at] = char;
            }
            for more in [&b"A"[..], b"=", b"==", b"===", b"\n", b" "] {
                let text = [&text, more].concat();
                assert_eq!(URL_SAFE_NO_PAD.decode_to_vec(&text).ok(), decode(&text));
            }
        }
    }

    /// Both ways to write a cursor give the same, and it is read again, on both
    /// sides of the lengths that are treated differently.
    #[test]
    fn cursors_of_every_length() {
        for len in (0..600).chain([5000]) {
            let cursor = OpaqueCursor("\u{e9}".repeat(len / 2) + &"x".repeat(len % 2));
            let text = cursor.encode_cursor().unwrap();
            assert_eq!(text, encode(&json::to_vec(&cursor.0).unwrap()));
            let mut out = JsonWriter::default();
            out.raw("[");
            cursor.write_cursor(&mut out).unwrap();
            assert_eq!(out.finish().to_string(), format!("[\"{text}\""));
            let read = OpaqueCursor::<String>::decode_cursor(&text).unwrap();
            assert_eq!(read.0, cursor.0);
        }
    }

    #[test]
    fn a_value_without_json_is_no_cursor() {
        let cursor = OpaqueCursor(std::collections::BTreeMap::from([((1, 2), 3)]));
        assert!(cursor.encode_cursor().is_err());
        let mut out = JsonWriter::default();
        out.raw("[");
        assert!(cursor.write_cursor(&mut out).is_err());
        assert_eq!(out.finish().to_string(), "[");
    }

    #[test]
    fn a_plain_float_is_a_cursor_if_it_is_finite() {
        assert_eq!(f64::decode_cursor("-1.5e3"), Ok(-1500.0));
        assert!(matches!(
            f64::decode_cursor("one"),
            Err(FloatCursorError::Parse(_))
        ));
        for text in ["NaN", "nan", "inf", "-Infinity", "1e999"] {
            let refused = Some(FloatCursorError::NotFinite);
            assert_eq!(f64::decode_cursor(text).err(), refused, "{text}");
            assert_eq!(f32::decode_cursor(text).err(), refused, "{text}");
        }
        for float in [f64::NAN, f64::INFINITY] {
            let mut out = JsonWriter::default();
            out.raw("[");
            assert!(float.encode_cursor().is_err());
            assert!(float.write_cursor(&mut out).is_err());
            assert!((float as f32).encode_cursor().is_err());
            assert!((float as f32).write_cursor(&mut out).is_err());
            assert_eq!(out.finish().to_string(), "[");
        }
    }

    #[test]
    fn a_float_that_is_not_finite_is_no_cursor() {
        #[derive(Serialize, Deserialize)]
        struct Tuple(u8, f32);
        #[derive(Serialize, Deserialize)]
        enum Place {
            Of(f64),
            Between(f64, Option<f64>),
            Named { at: Vec<f64> },
        }

        #[track_caller]
        fn refused<T: Serialize + DeserializeOwned>(value: T) {
            let cursor = OpaqueCursor(value);
            let err = cursor.encode_cursor().unwrap_err();
            assert_eq!(err.message, "A cursor cannot represent the value.");
            let source = err.source::<json::Error>().unwrap();
            assert_eq!(source.kind(), json::ErrorKind::Unwritable);
            let mut out = JsonWriter::default();
            out.raw("[");
            assert!(cursor.write_cursor(&mut out).is_err());
            assert_eq!(out.finish().to_string(), "[");
        }

        for float in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            refused(float);
            refused(Position {
                id: 1,
                score: float,
                name: String::new(),
            });
            refused(Tuple(1, float as f32));
            refused(Some((1, [0.0, float])));
            refused(std::collections::BTreeMap::from(
                [("a", float)].map(|(k, v)| (k.to_string(), v)),
            ));
            refused(Place::Of(float));
            refused(Place::Between(0.0, Some(float)));
            refused(Place::Named { at: vec![float] });
        }
        for place in [Place::Of(1.5), Place::Between(0.0, None)] {
            assert!(OpaqueCursor(place).encode_cursor().is_ok());
        }
    }

    /// Those of `time` are the same text as those of `chrono`.
    #[cfg(feature = "time")]
    #[test]
    fn a_time_of_time_is_the_same_after_its_cursor() {
        use time::{OffsetDateTime, Timestamp, UtcDateTime, UtcOffset, macros::datetime};

        for (time, cursor) in [
            (
                datetime!(2024-01-02 03:04:05 UTC),
                "2024-01-02T03:04:05.000000Z",
            ),
            (
                datetime!(2024-01-02 03:04:05.12 +01:00),
                "2024-01-02T02:04:05.120000Z",
            ),
            (
                datetime!(1969-12-31 23:59:59.000000001 UTC),
                "1969-12-31T23:59:59.000000001Z",
            ),
            (
                datetime!(9999-12-31 23:59:59.999999999 UTC),
                "9999-12-31T23:59:59.999999999Z",
            ),
            (
                datetime!(0000-01-01 00:00 UTC),
                "0000-01-01T00:00:00.000000Z",
            ),
        ] {
            assert_eq!(time.encode_cursor().unwrap(), cursor);
            assert_eq!(OffsetDateTime::decode_cursor(cursor), Ok(time));
            let utc = UtcDateTime::from(time);
            assert_eq!(utc.encode_cursor().unwrap(), cursor);
            assert_eq!(UtcDateTime::decode_cursor(cursor), Ok(utc));
            let instant = Timestamp::from(time);
            assert_eq!(instant.encode_cursor().unwrap(), cursor);
            assert_eq!(Timestamp::decode_cursor(cursor), Ok(instant));
            let mut out = JsonWriter::default();
            time.write_cursor(&mut out).unwrap();
            assert_eq!(out.finish(), crate::Value::from(cursor));
            #[cfg(feature = "chrono")]
            {
                use chrono::{DateTime, Utc};

                let other = DateTime::<Utc>::decode_cursor(cursor).unwrap();
                assert_eq!(other.encode_cursor().unwrap(), cursor);
            }
        }
        // Without a year of four digits in UTC there is none.
        let west = UtcOffset::from_hms(-1, 0, 0).unwrap();
        for time in [
            datetime!(-0044-03-15 00:00 UTC),
            datetime!(9999-12-31 23:59:59).assume_offset(west),
        ] {
            assert!(time.encode_cursor().is_err());
            assert!(time.write_cursor(&mut JsonWriter::default()).is_err());
        }
        for cursor in ["", "2024-01-02", "+10000-01-01T00:00:00.000000Z"] {
            assert!(OffsetDateTime::decode_cursor(cursor).is_err(), "{cursor}");
        }
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn a_time_is_the_same_after_its_cursor() {
        use chrono::{DateTime, Utc};

        for (text, cursor) in [
            // As they were before they had nanoseconds.
            ("2024-01-02T03:04:05Z", "2024-01-02T03:04:05.000000Z"),
            ("2024-01-02T03:04:05.123Z", "2024-01-02T03:04:05.123000Z"),
            ("2024-01-02T03:04:05.123456Z", "2024-01-02T03:04:05.123456Z"),
            (
                "2024-01-02T03:04:05.123456789Z",
                "2024-01-02T03:04:05.123456789Z",
            ),
            (
                "1969-12-31T23:59:59.000000001Z",
                "1969-12-31T23:59:59.000000001Z",
            ),
            (
                "2016-12-31T23:59:60.000000001Z",
                "2016-12-31T23:59:60.000000001Z",
            ),
            ("+10000-01-01T00:00:00Z", "+10000-01-01T00:00:00.000000Z"),
            ("-0044-03-15T00:00:00Z", "-0044-03-15T00:00:00.000000Z"),
        ] {
            let time: DateTime<Utc> = text.parse().unwrap();
            assert_eq!(time.encode_cursor().unwrap(), cursor);
            assert_eq!(DateTime::<Utc>::decode_cursor(cursor), Ok(time), "{text}");
        }
        for time in [DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC] {
            let cursor = time.encode_cursor().unwrap();
            assert_eq!(DateTime::<Utc>::decode_cursor(&cursor), Ok(time));
        }
    }
}
