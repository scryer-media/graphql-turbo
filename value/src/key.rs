/// Bytes a [`Key`] keeps in itself.
const SHORT: usize = 30;

/// The JSON before the value of a field: a comma, the key and a colon.
///
/// Every field of every object writes one, so most of them are kept where the
/// copy has a length the compiler knows.
pub struct Key(Text);

enum Text {
    Short { len: u8, text: [u8; SHORT] },
    Long(Box<[u8]>),
}

impl Key {
    /// The JSON for a name, which has nothing in it that JSON escapes.
    #[must_use]
    pub fn new(name: &str) -> Self {
        let json = format!(r#","{name}":"#).into_bytes();
        let mut text = [0; SHORT];
        match (text.get_mut(..json.len()), u8::try_from(json.len())) {
            (Some(start), Ok(len)) => {
                start.copy_from_slice(&json);
                Self(Text::Short { len, text })
            }
            _ => Self(Text::Long(json.into())),
        }
    }

    /// The bytes it has beside itself.
    #[must_use]
    pub fn heap_size(&self) -> usize {
        match &self.0 {
            Text::Short { .. } => 0,
            Text::Long(json) => json.len(),
        }
    }

    /// Appends the JSON, without the comma for the first field of an object.
    #[inline]
    pub fn write(&self, out: &mut Vec<u8>, first: bool) {
        match &self.0 {
            Text::Short { len, text } if !first => {
                let end = out.len() + usize::from(*len);
                out.extend_from_slice(text);
                out.truncate(end);
            }
            Text::Short { len, text } => {
                let json = text.get(1..usize::from(*len)).unwrap_or_default();
                out.extend_from_slice(json);
            }
            Text::Long(json) => {
                out.extend_from_slice(json.get(usize::from(first)..).unwrap_or_default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Key;

    #[test]
    fn keys_of_any_length() {
        for len in 1..70 {
            let name = "n".repeat(len);
            let mut out = b"{".to_vec();
            Key::new(&name).write(&mut out, true);
            out.push(b'1');
            Key::new(&name).write(&mut out, false);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(r#"{{"{name}":1,"{name}":"#)
            );
        }
    }
}
