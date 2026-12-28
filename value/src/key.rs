// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::Name;
#[cfg(feature = "json")]
use crate::escape;

/// Bytes a [`Key`] keeps in itself.
const SHORT: usize = 30;

/// How much there is around the name.
const AROUND: usize = r#","":"#.len();

/// The JSON before the value of a field: a comma, the key and a colon. The first
/// field of an object has the brace that opens the object in place of the comma.
///
/// Every field of every object writes one, so most of them are kept where the
/// copy has a length the compiler knows.
pub struct Key(Text);

// Without JSON there is nothing that reads them.
#[cfg_attr(not(feature = "json"), allow(dead_code))]
enum Text {
    Short {
        len: u8,
        text: [u8; SHORT],
    },
    /// The name in the document, which is not copied: there is a key for each place
    /// that a fragment is used in.
    Long {
        name: Name,
        first: bool,
    },
}

impl Key {
    /// The most room that [`Key::write`] asks for beyond the length of the JSON.
    pub const ROOM: usize = SHORT;

    /// The JSON for a name, which has nothing in it that JSON escapes. `first`
    /// tells whether the field is the first one of its object.
    #[must_use]
    pub fn new(name: &Name, first: bool) -> Self {
        let before = if first { b'{' } else { b',' };
        let mut text = [0; SHORT];
        if let Some((start, rest)) = text.split_first_chunk_mut::<2>()
            && let Some((middle, rest)) = rest.split_at_mut_checked(name.len())
            && let Some((end, _)) = rest.split_first_chunk_mut::<2>()
            && let Ok(len) = u8::try_from(name.len() + AROUND)
        {
            *start = [before, b'"'];
            middle.copy_from_slice(name.as_bytes());
            *end = *b"\":";
            return Self(Text::Short { len, text });
        }
        let name = name.clone();
        Self(Text::Long { name, first })
    }

    /// How long the JSON is.
    #[must_use]
    pub fn json_len(&self) -> usize {
        match &self.0 {
            Text::Short { len, .. } => usize::from(*len),
            Text::Long { name, .. } => name.len() + AROUND,
        }
    }

    /// The JSON as the first bytes of a block, if it is short enough.
    #[cfg(feature = "json")]
    #[inline(always)]
    #[must_use]
    pub fn block(&self) -> Option<(&[u8; Self::ROOM], usize)> {
        match &self.0 {
            Text::Short { len, text } => Some((text, usize::from(*len))),
            Text::Long { .. } => None,
        }
    }

    /// Appends the JSON.
    #[cfg(feature = "json")]
    #[inline]
    pub fn write(&self, out: &mut Vec<u8>) {
        match &self.0 {
            Text::Short { len, text } => escape::append_start(out, text, usize::from(*len)),
            Text::Long { name, first } => write_long(out, name, *first),
        }
    }
}

#[cfg(feature = "json")]
#[inline(never)]
fn write_long(out: &mut Vec<u8>, name: &Name, first: bool) {
    out.reserve(name.len() + AROUND);
    out.extend_from_slice(if first { b"{\"" } else { b",\"" });
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b"\":");
}

#[cfg(all(test, feature = "json"))]
mod tests {
    use super::{Key, Text};
    use crate::Name;

    #[test]
    fn a_long_name_is_not_copied() {
        let name = Name::new("n".repeat(27));
        let Text::Long { name: kept, .. } = Key::new(&name, true).0 else {
            panic!("a long one");
        };
        assert_eq!(kept.as_ptr(), name.as_ptr());
    }

    #[test]
    fn keys_of_any_length() {
        for len in 1..70 {
            let name = Name::new("n".repeat(len));
            let mut out = Vec::new();
            let key = Key::new(&name, true);
            key.write(&mut out);
            assert_eq!(out.len(), key.json_len());
            out.push(b'1');
            Key::new(&name, false).write(&mut out);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(r#"{{"{name}":1,"{name}":"#)
            );
        }
    }
}
