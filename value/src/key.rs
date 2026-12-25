// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "json")]
use crate::escape;

/// Bytes a [`Key`] keeps in itself.
const SHORT: usize = 30;

/// The JSON before the value of a field: a comma, the key and a colon. The first
/// field of an object has the brace that opens the object in place of the comma.
///
/// Every field of every object writes one, so most of them are kept where the
/// copy has a length the compiler knows.
pub struct Key(Text);

enum Text {
    Short { len: u8, text: [u8; SHORT] },
    Long(Box<[u8]>),
}

impl Key {
    /// The most room that [`Key::write`] asks for beyond the length of the JSON.
    pub const ROOM: usize = SHORT;

    /// The JSON for a name, which has nothing in it that JSON escapes. `first`
    /// tells whether the field is the first one of its object.
    #[must_use]
    pub fn new(name: &str, first: bool) -> Self {
        let before = if first { b'{' } else { b',' };
        const AROUND: usize = r#","":"#.len();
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
        let mut json = Vec::with_capacity(name.len() + AROUND);
        json.extend_from_slice(&[before, b'"']);
        json.extend_from_slice(name.as_bytes());
        json.extend_from_slice(b"\":");
        Self(Text::Long(json.into()))
    }

    /// The bytes it has beside itself.
    #[must_use]
    pub fn heap_size(&self) -> usize {
        match &self.0 {
            Text::Short { .. } => 0,
            Text::Long(json) => json.len(),
        }
    }

    /// The JSON, with the comma or the brace first.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Text::Short { len, text } => text.get(..usize::from(*len)).unwrap_or(text),
            Text::Long(json) => json,
        }
    }

    /// Appends the JSON.
    #[cfg(feature = "json")]
    #[inline]
    pub fn write(&self, out: &mut Vec<u8>) {
        match &self.0 {
            Text::Short { len, text } => escape::append_start(out, text, usize::from(*len)),
            Text::Long(json) => out.extend_from_slice(json),
        }
    }
}

#[cfg(all(test, feature = "json"))]
mod tests {
    use super::Key;

    #[test]
    fn keys_of_any_length() {
        for len in 1..70 {
            let name = "n".repeat(len);
            let mut out = Vec::new();
            Key::new(&name, true).write(&mut out);
            out.push(b'1');
            Key::new(&name, false).write(&mut out);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(r#"{{"{name}":1,"{name}":"#)
            );
        }
    }
}
