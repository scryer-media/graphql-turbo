// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    native::{NativeScalar, native_error, short_scalar},
    short_text::ShortText,
};

/// The scalar `UUID`: 128 bits that identify something.
///
/// It is text both ways, 36 characters with hyphens, as [RFC 9562] and the
/// scalar's [specification] have it. No feature has to be turned on for it. The
/// `Uuid` of the crate `uuid` is the same scalar, and is converted with `From`.
///
/// Digits of either case are read, and small ones are written. The other ways to
/// write one, in braces, after `urn:uuid:` or without hyphens, are refused. Which
/// version it is, is not looked at.
///
/// [RFC 9562]: https://datatracker.ietf.org/doc/html/rfc9562#section-4
/// [specification]: https://scalars.graphql.org/chillicream/uuid.html
///
/// # Examples
///
/// ```
/// use graphql_turbo::Uuid;
///
/// let id = Uuid::parse("F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6")?;
/// assert_eq!(id.to_string(), "f81d4fae-7dec-11d0-a765-00a0c91e6bf6");
/// assert_eq!(id.0[..2], [0xf8, 0x1d]);
/// # Ok::<_, graphql_turbo::UuidError>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid(pub [u8; 16]);

native_error! {
    /// Why there is no [`Uuid`] for a text.
    pub enum UuidError {
        /// The text does not have 36 characters with a `-` after 8, 12, 16 and 20
        /// others.
        Format => "no 8, 4, 4, 4 and 12 digits with hyphens between them",
        /// One of them is no hexadecimal digit.
        Digit => "a character that is no hexadecimal digit",
    }
}

const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Whether a `-` is before the byte.
const fn starts_group(at: usize) -> bool {
    matches!(at, 4 | 6 | 8 | 10)
}

impl Uuid {
    /// Reads the text of a UUID, as an argument of the scalar is read.
    ///
    /// # Errors
    ///
    /// What is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, UuidError> {
        let mut text = text.as_bytes();
        if text.len() != 36 {
            return Err(UuidError::Format);
        }
        let mut bytes = [0; 16];
        for (at, byte) in bytes.iter_mut().enumerate() {
            if starts_group(at) {
                text = text.strip_prefix(b"-").ok_or(UuidError::Format)?;
            }
            let ([high, low], rest) = text.split_first_chunk().ok_or(UuidError::Format)?;
            *byte = digit(*high)? << 4 | digit(*low)?;
            text = rest;
        }
        Ok(Self(bytes))
    }

    fn text(self) -> ShortText {
        let mut text = ShortText::new();
        for (at, byte) in self.0.into_iter().enumerate() {
            if starts_group(at) {
                text.push(b'-');
            }
            let digit = |value: u8| DIGITS[usize::from(value & 15)];
            text.put([digit(byte >> 4), digit(byte)]);
        }
        text
    }
}

fn digit(digit: u8) -> Result<u8, UuidError> {
    match digit {
        b'0'..=b'9' => Ok(digit - b'0'),
        b'a'..=b'f' => Ok(digit - b'a' + 10),
        b'A'..=b'F' => Ok(digit - b'A' + 10),
        // A hyphen where a digit is, or the other way around.
        b'-' => Err(UuidError::Format),
        _ => Err(UuidError::Digit),
    }
}

impl From<[u8; 16]> for Uuid {
    fn from(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl NativeScalar for Uuid {
    const NAME: &'static str = "UUID";
    const QUALIFIED_NAME: &'static str = "UUID!";
    const DESCRIPTION: &'static str = "An identifier of 128 bits, in the format of RFC 9562, such \
                                       as `f81d4fae-7dec-11d0-a765-00a0c91e6bf6`.";
    const SPECIFIED_BY_URL: Option<&'static str> =
        Some("https://scalars.graphql.org/chillicream/uuid.html");
    const EXPECTED: &'static str = "a UUID such as f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
}

short_scalar!(Uuid, UuidError);
