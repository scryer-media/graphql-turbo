use std::{fmt, str::FromStr};

use sha2::{Digest, Sha256};

use super::PersistedQueryError;

/// The SHA-256 hash of the text of a query.
///
/// It is read from 64 hexadecimal digits, and written as lowercase ones.
#[derive(Clone, Copy)]
pub struct QueryHash([u8; 32]);

#[cfg(test)]
thread_local! {
    /// How many texts this thread hashed.
    pub(super) static HASHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl QueryHash {
    /// The hash of a text.
    #[must_use]
    pub fn of(query: &str) -> Self {
        #[cfg(test)]
        HASHED.set(HASHED.get() + 1);
        Self(Sha256::digest(query.as_bytes()).into())
    }

    /// The bytes of the hash.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for QueryHash {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl FromStr for QueryHash {
    type Err = PersistedQueryError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text: &[u8; 64] = text
            .as_bytes()
            .try_into()
            .map_err(|_| PersistedQueryError::Invalid)?;
        let mut bytes = [0; 32];
        for (byte, digits) in bytes.iter_mut().zip(text.as_chunks::<2>().0) {
            let [high, low] = digits.map(digit);
            *byte = high.ok_or(PersistedQueryError::Invalid)? << 4
                | low.ok_or(PersistedQueryError::Invalid)?;
        }
        Ok(Self(bytes))
    }
}

fn digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for QueryHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for QueryHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// How long it takes does not say where the two differ.
impl PartialEq for QueryHash {
    fn eq(&self, other: &Self) -> bool {
        let (words, _) = self.0.as_chunks::<8>();
        let (others, _) = other.0.as_chunks::<8>();
        let differ = words.iter().zip(others).fold(0, |differ, (a, b)| {
            std::hint::black_box(differ | (u64::from_ne_bytes(*a) ^ u64::from_ne_bytes(*b)))
        });
        differ == 0
    }
}

impl Eq for QueryHash {}

/// It is evenly spread already. The hasher of the tables adds the seed that a
/// client does not know.
impl std::hash::Hash for QueryHash {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let [a, b, c, d, e, f, g, h, ..] = self.0;
        state.write_u64(u64::from_ne_bytes([a, b, c, d, e, f, g, h]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn is_sha_256() {
        assert_eq!(QueryHash::of("").to_string(), EMPTY);
        assert_eq!(QueryHash::of("abc").to_string(), ABC);
        assert_eq!(ABC.parse(), Ok(QueryHash::of("abc")));
        assert_eq!(ABC.to_uppercase().parse(), Ok(QueryHash::of("abc")));
        assert_ne!(QueryHash::of("abc"), QueryHash::of(""));
    }

    #[test]
    fn a_difference_anywhere_counts() {
        let hash = QueryHash::of("abc");
        for at in 0..32 {
            let mut other = hash;
            other.0[at] ^= 0x10;
            assert_ne!(hash, other);
        }
    }

    #[test]
    fn anything_else_is_refused() {
        let texts = [
            String::new(),
            ABC[1..].to_string(),
            format!("{ABC}0"),
            ABC.replace('b', "g"),
            ABC.replace('b', " "),
            format!("+{}", &ABC[1..]),
            // 64 bytes, but fewer characters.
            "\u{e9}".repeat(32),
        ];
        for text in texts {
            assert_eq!(
                text.parse::<QueryHash>(),
                Err(PersistedQueryError::Invalid),
                "{text}"
            );
        }
    }
}
