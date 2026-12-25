use std::{
    char::ParseCharError,
    convert::Infallible,
    fmt::Display,
    num::{ParseFloatError, ParseIntError},
    ops::{Deref, DerefMut},
    str::ParseBoolError,
};

use serde::{Serialize, de::DeserializeOwned};

use crate::{ID, JsonWriter, json};

/// Cursor type
///
/// A custom scalar that serializes as a string.
/// <https://relay.dev/graphql/connections.htm#sec-Cursor>
pub trait CursorType: Sized {
    /// Error type for `decode_cursor`.
    type Error: Display;

    /// Decode cursor from string.
    fn decode_cursor(s: &str) -> Result<Self, Self::Error>;

    /// Encode cursor to string.
    fn encode_cursor(&self) -> String;

    /// Write the string `encode_cursor` gives. There is one for every edge, so
    /// it is worth it to write a cursor without making a `String` first.
    fn write_cursor(&self, out: &mut JsonWriter) {
        out.string(&self.encode_cursor());
    }
}

macro_rules! cursor_type_int_impl {
    ($($t:ty)*) => {$(
        impl CursorType for $t {
            type Error = ParseIntError;

            fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
                s.parse()
            }

            fn encode_cursor(&self) -> String {
                self.to_string()
            }

            fn write_cursor(&self, out: &mut JsonWriter) {
                out.display(self);
            }
        }
    )*}
}

cursor_type_int_impl! { isize i8 i16 i32 i64 i128 usize u8 u16 u32 u64 u128 }

impl CursorType for f32 {
    type Error = ParseFloatError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

impl CursorType for f64 {
    type Error = ParseFloatError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

impl CursorType for char {
    type Error = ParseCharError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.string(self.encode_utf8(&mut [0; 4]));
    }
}

impl CursorType for bool {
    type Error = ParseBoolError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

impl CursorType for String {
    type Error = Infallible;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        Ok(s.to_string())
    }

    fn encode_cursor(&self) -> String {
        self.clone()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.string(self);
    }
}

impl CursorType for ID {
    type Error = Infallible;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        Ok(s.to_string().into())
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.string(self);
    }
}

#[cfg(feature = "chrono")]
impl CursorType for chrono::DateTime<chrono::Utc> {
    type Error = chrono::ParseError;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        Ok(chrono::DateTime::parse_from_rfc3339(s)?.with_timezone::<chrono::Utc>(&chrono::Utc {}))
    }

    fn encode_cursor(&self) -> String {
        self.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
    }
}

#[cfg(feature = "jiff")]
impl CursorType for jiff::Timestamp {
    type Error = jiff::Error;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

#[cfg(feature = "uuid")]
impl CursorType for uuid::Uuid {
    type Error = uuid::Error;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }

    fn encode_cursor(&self) -> String {
        self.to_string()
    }

    fn write_cursor(&self, out: &mut JsonWriter) {
        out.display(self);
    }
}

/// A opaque cursor that encode/decode the value to base64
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

impl<T> CursorType for OpaqueCursor<T>
where
    T: Serialize + DeserializeOwned,
{
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn decode_cursor(s: &str) -> Result<Self, Self::Error> {
        use base64::Engine;

        let data = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s)?;
        Ok(Self(json::from_slice(&data)?))
    }

    fn encode_cursor(&self) -> String {
        use base64::Engine;

        let value = json::to_vec(&self.0).unwrap_or_default();
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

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
        let cursor = OpaqueCursor(position).encode_cursor();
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
        use base64::Engine;

        for text in ["{\"id\":\"secret\"}", "secret"] {
            let cursor = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text);
            let err = OpaqueCursor::<Position>::decode_cursor(&cursor)
                .err()
                .unwrap();
            assert!(err.is::<json::Error>());
            assert!(!format!("{err} {err:?}").contains("secret"));
        }
    }
}
