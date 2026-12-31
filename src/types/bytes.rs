// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt;

#[cfg(feature = "resolvers")]
use base64_simd::{Base64, STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

use graphql_turbo_value::__private::take_room;

use super::native::{NativeScalar, native_error, native_scalar, native_text, parse_text};
#[cfg(not(feature = "resolvers"))]
use crate::schema_only::base64::{Base64, STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use crate::{InputValueError, InputValueResult, ScalarType, Value, int_width::InputRules};
#[cfg(feature = "resolvers")]
use crate::{
    JsonWriter, Output,
    resolver_utils::{Returned, View},
};

/// How many bytes an argument may have, unless the schema says otherwise.
pub(crate) const BYTES_LIMIT: u32 = 16 * 1024 * 1024;

/// The scalar `Bytes`: any bytes, as base64 text.
///
/// The text is that of [RFC 4648] with the standard alphabet and padding. An
/// argument may also have the URL-safe alphabet, and no padding. No feature has
/// to be turned on for it. The `Bytes` of the crate `bytes` is the same scalar,
/// and is converted with `From`.
///
/// An argument may have 16 MiB, or as many bytes as
/// [`SchemaBuilder::limit_decoded_bytes`] says. For files, use an
/// [`Upload`](crate::Upload): base64 is a third longer, and all of it is in
/// memory, also while the rest of the request is read.
///
/// [RFC 4648]: https://datatracker.ietf.org/doc/html/rfc4648
/// [`SchemaBuilder::limit_decoded_bytes`]: crate::SchemaBuilder::limit_decoded_bytes
///
/// # Examples
///
/// ```
/// use graphql_turbo::Bytes;
///
/// let bytes = Bytes::parse("-_8")?;
/// assert_eq!(bytes.0, [0xfb, 0xff]);
/// assert_eq!(bytes.to_string(), "+/8=");
/// # Ok::<_, graphql_turbo::BytesError>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub Vec<u8>);

native_error! {
    /// Why there are no [`Bytes`] for a text.
    pub enum BytesError {
        /// It has a character that is not of the alphabet, or it has characters of
        /// both alphabets.
        Alphabet => "a character that is not of the alphabet",
        /// It ends in the middle of a byte, or it is not padded to a multiple of
        /// four characters though it has padding.
        Length => "a length or a padding that is wrong",
        /// The last character has bits that belong to no byte and are not zero.
        Trailing => "bits after the last byte",
        /// It stands for more bytes than are allowed.
        TooLong => "more bytes than are allowed",
    }
}

/// The alphabet that the text is written in, if it is as long as such text can be.
fn alphabet(text: &str, max_bytes: u32) -> Result<&'static Base64, BytesError> {
    let text = text.as_bytes();
    let padding = text.iter().rev().take_while(|byte| **byte == b'=').count();
    let digits = text.len() - padding;
    // Three for each four characters, and none for one that is left.
    let bytes = digits / 4 * 3 + (digits % 4).saturating_sub(1);
    if u32::try_from(bytes).map_or(true, |bytes| bytes > max_bytes) {
        return Err(BytesError::TooLong);
    }
    if digits % 4 == 1 || padding > 0 && (padding > 2 || !text.len().is_multiple_of(4)) {
        return Err(BytesError::Length);
    }
    // Without an early end, many are compared at once.
    let url_safe = text
        .iter()
        .fold(false, |found, byte| found | matches!(byte, b'-' | b'_'));
    Ok(match (url_safe, padding > 0) {
        (false, true) => &STANDARD,
        (false, false) => &STANDARD_NO_PAD,
        (true, true) => &URL_SAFE,
        (true, false) => &URL_SAFE_NO_PAD,
    })
}

/// Why text that is as long as it can be is none in the alphabet.
#[cold]
fn why(text: &str, base64: &Base64) -> BytesError {
    let alphabet = base64.charset();
    let text = text.trim_end_matches('=');
    if text.bytes().all(|byte| alphabet.contains(&byte)) {
        BytesError::Trailing
    } else {
        BytesError::Alphabet
    }
}

impl Bytes {
    /// Reads base64 text, as an argument of the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text, or that it stands for more than 16 MiB.
    pub fn parse(text: &str) -> Result<Self, BytesError> {
        Self::parse_with_limit(text, BYTES_LIMIT)
    }

    /// The same for at most `max_bytes`. Nothing is decoded if there are more.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse_with_limit(text: &str, max_bytes: u32) -> Result<Self, BytesError> {
        let base64 = alphabet(text, max_bytes)?;
        base64
            .decode_to_vec(text)
            .map(Self)
            .map_err(|_| why(text, base64))
    }
}

/// How long the text is with its quotes.
const fn text_len(bytes: &[u8]) -> usize {
    bytes.len().div_ceil(3).saturating_mul(4).saturating_add(2)
}

/// The text of the bytes. There is none if it is longer than a response may be.
pub(crate) fn encode(bytes: &[u8]) -> String {
    if !take_room(text_len(bytes)) {
        return String::new();
    }
    STANDARD.encode_to_string(bytes)
}

/// Appends the text with its quotes, or nothing if it is longer than a response may be.
#[cfg(feature = "resolvers")]
pub(crate) fn write(bytes: &[u8], out: &mut JsonWriter) {
    if !take_room(text_len(bytes)) {
        return;
    }
    let out = out.text_mut();
    out.push(b'"');
    STANDARD.encode_append(bytes, out);
    out.push(b'"');
}

/// A scalar that is kept as it is, and not as text, until the response is written.
#[cfg(feature = "resolvers")]
pub(crate) struct Kept<T>(pub(crate) T);

#[cfg(feature = "resolvers")]
impl<T: ScalarType + Send + Sync> Output for Kept<T> {
    fn view(&self) -> View<'_> {
        self.0.scalar_view()
    }
}

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A multiple of three, so that only the last text has padding.
        for bytes in self.0.chunks(768) {
            #[cfg(feature = "resolvers")]
            let mut text = [0; 1024];
            #[cfg(feature = "resolvers")]
            let text = STANDARD.encode_as_str(bytes, base64_simd::Out::from_slice(&mut text));
            #[cfg(not(feature = "resolvers"))]
            let text = &STANDARD.encode_to_string(bytes);
            f.write_str(text)?;
        }
        Ok(())
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(bytes: Bytes) -> Self {
        bytes.0
    }
}

impl From<&[u8]> for Bytes {
    fn from(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }
}

impl NativeScalar for Bytes {
    const NAME: &'static str = "Bytes";
    const QUALIFIED_NAME: &'static str = "Bytes!";
    const DESCRIPTION: &'static str = "Any bytes, as base64 text of RFC 4648 with padding. An \
                                       argument may also be URL-safe or without padding.";
    const SPECIFIED_BY_URL: Option<&'static str> = None;
    const EXPECTED: &'static str = "base64 text";
}

native_scalar!(Bytes as Bytes);
native_text!(Bytes, BytesError);

/// Reads an argument of a schema, which may have a limit of its own.
pub(crate) fn parse_bytes<T: crate::InputType + From<Bytes>>(value: &Value) -> InputValueResult<T> {
    parse_text::<Bytes, _, _>(&value, |text| {
        Bytes::parse_with_limit(text, InputRules::current().bytes).map(T::from)
    })
}

impl ScalarType for Bytes {
    const LOOKS: bool = true;

    fn parse(value: Value) -> InputValueResult<Self> {
        Self::parse_ref(&value)
    }

    fn parse_ref(value: &Value) -> InputValueResult<Self> {
        parse_bytes(value)
    }

    fn check(value: &Value) -> Result<(), InputValueError<Self>> {
        parse_text::<Self, _, _>(value, |text| {
            let base64 = alphabet(text, InputRules::current().bytes)?;
            match base64.check(text.as_bytes()) {
                Ok(()) => Ok(Self::default()),
                Err(_) => Err(why(text, base64)),
            }
        })
        .map(drop)
    }

    fn to_value(&self) -> Value {
        Value::String(encode(&self.0))
    }

    #[cfg(feature = "resolvers")]
    fn write_json(&self, out: &mut JsonWriter) {
        write(&self.0, out);
    }

    #[cfg(feature = "resolvers")]
    fn into_scalar_returned<'a>(self, _name: Option<&str>) -> Returned<'a> {
        Kept(self).into_returned()
    }
}
