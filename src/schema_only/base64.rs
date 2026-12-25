// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Base64 for the `Bytes` that are the default of an argument, which the schema
//! has as text. There are few and short ones.

const DIGITS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

pub struct Base64 {
    last_two: [u8; 2],
    has_padding: bool,
}

pub static STANDARD: Base64 = Base64 {
    last_two: *b"+/",
    has_padding: true,
};
pub static STANDARD_NO_PAD: Base64 = Base64 {
    last_two: *b"+/",
    has_padding: false,
};
pub static URL_SAFE: Base64 = Base64 {
    last_two: *b"-_",
    has_padding: true,
};
pub static URL_SAFE_NO_PAD: Base64 = Base64 {
    last_two: *b"-_",
    has_padding: false,
};

/// The text is none of this alphabet, or has bits left over.
pub struct Malformed;

impl Base64 {
    pub fn charset(&self) -> Vec<u8> {
        [&DIGITS[..], &self.last_two].concat()
    }

    pub fn encode_to_string(&self, bytes: impl AsRef<[u8]>) -> String {
        let digits = self.charset();
        let mut text = String::new();
        for chunk in bytes.as_ref().chunks(3) {
            let bits = (0..3).fold(0, |bits, at| {
                bits << 8 | u32::from(chunk.get(at).copied().unwrap_or(0))
            });
            for at in 0..=chunk.len() {
                let digit = bits >> (18 - 6 * at) & 63;
                text.push(char::from(digits[digit as usize]));
            }
            if self.has_padding {
                text.extend(std::iter::repeat_n('=', 3 - chunk.len()));
            }
        }
        text
    }

    /// Decodes a text whose length and padding are right.
    pub fn decode_to_vec(&self, text: impl AsRef<[u8]>) -> Result<Vec<u8>, Malformed> {
        let digits = self.charset();
        let mut bytes = Vec::new();
        let (mut bits, mut count) = (0_u32, 0);
        for byte in text.as_ref().iter().filter(|byte| **byte != b'=') {
            let digit = digits.iter().position(|digit| digit == byte);
            bits = bits << 6 | digit.ok_or(Malformed)? as u32;
            count += 6;
            if count >= 8 {
                count -= 8;
                bytes.push((bits >> count) as u8);
                bits &= (1 << count) - 1;
            }
        }
        if bits == 0 { Ok(bytes) } else { Err(Malformed) }
    }

    pub fn check(&self, text: &[u8]) -> Result<(), Malformed> {
        self.decode_to_vec(text).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Bytes, BytesError};

    #[test]
    fn it_is_the_base64_of_the_rfc() {
        for (bytes, padded, short) in [
            (&b""[..], "", ""),
            (b"f", "Zg==", "Zg"),
            (b"fo", "Zm8=", "Zm8"),
            (b"foo", "Zm9v", "Zm9v"),
            (b"foob", "Zm9vYg==", "Zm9vYg"),
            (b"\xfb\xff", "+/8=", "-_8"),
        ] {
            assert_eq!(Bytes::from(bytes).to_string(), padded);
            assert_eq!(Bytes::parse(padded).unwrap().0, bytes);
            assert_eq!(Bytes::parse(short).unwrap().0, bytes);
        }
        for (text, err) in [
            ("Zh==", BytesError::Trailing),
            ("Zm9=", BytesError::Trailing),
            ("Zm!v", BytesError::Alphabet),
            ("+_8=", BytesError::Alphabet),
            ("Zm9vY", BytesError::Length),
        ] {
            assert_eq!(Bytes::parse(text), Err(err), "{text}");
        }
    }
}
