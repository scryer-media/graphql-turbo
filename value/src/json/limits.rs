// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a text of JSON is refused for before a library reads it.
//!
//! One pass counts the bytes that matter to any of the limits. Few texts have enough of
//! them, and only those are looked at a byte at a time.

use serde_core::de::Visitor;

use super::{Error, ErrorKind, MAX_DEPTH, Result, check, check_len};

/// A text of JSON that is within the limits. It may still not be JSON.
#[derive(Clone, Copy)]
pub struct Limited<'a>(&'a str);

/// Why a text is not read.
#[derive(Debug)]
pub enum Refused {
    /// It has more values than it may have.
    TooManyValues,
    /// It is past another limit, or not UTF-8.
    Json(Error),
}

impl<'a> Limited<'a> {
    /// `max_values` is how many values the text may have: those in lists and objects and
    /// the lists and objects themselves.
    ///
    /// # Errors
    ///
    /// When the text is past a limit.
    pub fn new(text: &'a str, max_values: usize) -> Result<Self, Refused> {
        check_text(text.as_bytes(), max_values)?;
        Ok(Self(text))
    }

    /// [`Limited::new`] for bytes.
    ///
    /// # Errors
    ///
    /// Those of [`Limited::new`], and when the bytes are not UTF-8.
    pub fn from_slice(json: &'a [u8], max_values: usize) -> Result<Self, Refused> {
        match std::str::from_utf8(json) {
            Ok(text) => Self::new(text, max_values),
            Err(_) if has_more_values(json, max_values) => Err(Refused::TooManyValues),
            Err(_) => Err(Refused::Json(Error::refused(json, 0, 0))),
        }
    }

    /// [`Limited::from_slice`] for a text that may have any number of values.
    ///
    /// # Errors
    ///
    /// When the bytes are not UTF-8, or past a limit.
    pub fn with_any_values(json: &'a [u8]) -> Result<Self> {
        let text = std::str::from_utf8(json).map_err(|_| Error::refused(json, 0, 0))?;
        check_limits(json)?;
        Ok(Self(text))
    }

    /// Reads a JSON object or list with a visitor.
    ///
    /// # Errors
    ///
    /// Those of [`from_str_with`](super::from_str_with).
    pub fn read<V: Visitor<'a>>(self, visitor: V) -> Result<V::Value> {
        super::read_with(self.0, visitor)
    }
}

/// Refuses what one library would read and the other would not.
pub(super) fn check_limits(json: &[u8]) -> Result<()> {
    match check_text(json, usize::MAX) {
        // No text has that many.
        Ok(()) | Err(Refused::TooManyValues) => Ok(()),
        Err(Refused::Json(err)) => Err(err),
    }
}

fn check_text(json: &[u8], max_values: usize) -> Result<(), Refused> {
    let marks = Marks::of(json, max_values).ok_or(Refused::TooManyValues)?;
    check_len(json.len()).map_err(Refused::Json)?;
    let kind = if marks.opens > MAX_DEPTH && check::is_too_deep(json) {
        ErrorKind::TooDeep
    } else if marks.has_unicode_escape && has_bad_escape(json) {
        ErrorKind::Syntax
    } else {
        return Ok(());
    };
    // What comes first is what is wrong.
    let err = check(json).err();
    Err(Refused::Json(err.unwrap_or_else(|| Error::new(kind))))
}

/// In what nothing reads, `sonic-rs` takes any four bytes for the digits.
fn has_bad_escape(json: &[u8]) -> bool {
    #[cfg(feature = "sonic-rs")]
    return check::has_bad_escape(json);
    #[cfg(not(feature = "sonic-rs"))]
    {
        let _ = json;
        false
    }
}

/// Whether a text of JSON has more than `max` values, those in lists and objects and the
/// lists and objects themselves.
///
/// For what is not JSON the answer means nothing, and reading it finds that out.
#[must_use]
pub fn has_more_values(json: &[u8], max: usize) -> bool {
    // One byte for each, and one between two of them.
    json.len() / 2 >= max && Marks::of(json, max).is_none()
}

/// The bytes that a limit may be about, also those in strings.
#[derive(Default)]
struct Marks {
    /// The starts of lists and objects.
    opens: usize,
    commas: usize,
    has_unicode_escape: bool,
}

/// How many bytes are counted in the lanes of a vector: a count of them fits in a byte.
const BLOCK: usize = 192;

impl Marks {
    /// `None` if there are more than `max_values` values, as soon as that is known.
    fn of(json: &[u8], max_values: usize) -> Option<Self> {
        const { assert!(BLOCK <= u8::MAX as usize) }
        // One byte for each value, and one between two of them.
        let mut enough = match json.len() / 2 < max_values {
            true => usize::MAX,
            false => max_values,
        };
        let mut marks = Self::default();
        // Each byte is seen with the one after it, so the last one is left.
        let after = json.get(1..).unwrap_or_default();
        let (blocks, _) = after.as_chunks::<BLOCK>();
        let mut rest = json;
        for next in blocks {
            let Some((block, others)) = rest.split_first_chunk::<BLOCK>() else {
                break;
            };
            rest = others;
            // Most of a long string has none, and this is less work than to count.
            if !has_mark(block) {
                continue;
            }
            marks.add(block, next);
            // A value comes after each of them, except in what is empty.
            if marks.opens + marks.commas >= enough {
                if count(json, max_values) > max_values {
                    return None;
                }
                enough = usize::MAX;
            }
        }
        // The rest is shorter than a block, and has one byte that none comes after.
        marks.add(rest, rest.get(1..).unwrap_or_default());
        if let Some(last) = rest.last() {
            marks.opens += usize::from(is_open(*last));
            marks.commas += usize::from(*last == b',');
        }
        let is_past = marks.opens + marks.commas >= enough && count(json, max_values) > max_values;
        (!is_past).then_some(marks)
    }

    /// `next` has the byte after each one of the block, of which there are at most
    /// [`BLOCK`].
    #[inline(always)]
    fn add(&mut self, block: &[u8], next: &[u8]) {
        let (mut opens, mut commas, mut escapes) = (0_u8, 0_u8, 0_u8);
        for (byte, next) in block.iter().zip(next) {
            opens += u8::from(is_open(*byte));
            commas += u8::from(*byte == b',');
            escapes |= u8::from(*byte == b'\\') & u8::from(*next == b'u');
        }
        self.opens += usize::from(opens);
        self.commas += usize::from(commas);
        self.has_unicode_escape |= escapes != 0;
    }
}

/// Whether there is a comma, one of `[{` or, as it costs nothing more, one of `\|`.
#[inline(always)]
fn has_mark(block: &[u8; BLOCK]) -> bool {
    let marks = block.iter().fold(0, |marks, byte| {
        let is_open_or_next = (*byte | 0x20).wrapping_sub(b'{') <= 1;
        marks | u8::from(is_open_or_next) | u8::from(*byte == b',')
    });
    marks != 0
}

/// Whether it is `[` or `{`.
#[inline(always)]
fn is_open(byte: u8) -> bool {
    byte | 0x20 == b'{'
}

/// How many values there are, or more than `max`.
fn count(json: &[u8], max: usize) -> usize {
    let mut values = 1;
    let mut bytes = json.iter();
    // A list or object was just opened, which may have nothing in it.
    let mut is_open = false;
    while let Some(byte) = bytes.next() {
        match byte {
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            b']' | b'}' => is_open = false,
            _ if std::mem::take(&mut is_open) => values += 1,
            _ => {}
        }
        match byte {
            b'[' | b'{' => is_open = true,
            b',' => values += 1,
            b'"' => {
                while let Some(byte) = bytes.next() {
                    match byte {
                        b'"' => break,
                        b'\\' => {
                            bytes.next();
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if values > max {
            break;
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marks, one byte after the other.
    fn marks_of(json: &[u8]) -> (usize, usize, bool) {
        (
            json.iter().filter(|byte| b"[{".contains(byte)).count(),
            json.iter().filter(|byte| **byte == b',').count(),
            json.windows(2).any(|pair| pair == b"\\u"),
        )
    }

    #[test]
    fn every_mark_is_counted_wherever_it_is() {
        let of = |json: &[u8]| {
            let marks = Marks::of(json, usize::MAX).unwrap();
            (marks.opens, marks.commas, marks.has_unicode_escape)
        };
        for len in 0..=2 * BLOCK + 35 {
            // As many as a count of one block can have.
            for (byte, all) in [(b'[', (len, 0, false)), (b',', (0, len, false))] {
                assert_eq!(of(&vec![byte; len]), all, "{len}");
            }
            assert_eq!(of(&vec![b'u'; len]), (0, 0, false), "{len}");
            assert_eq!(of(&vec![b'\\'; len]), (0, 0, false), "{len}");
            for at in 0..len {
                let mut json = vec![b' '; len];
                for (byte, marks) in [(b'{', (1, 0, false)), (b',', (0, 1, false))] {
                    json[at] = byte;
                    assert_eq!(of(&json), marks, "{at} of {len}");
                }
                json[at] = b'\\';
                assert_eq!(of(&json), (0, 0, false), "{at} of {len}");
                if let Some(next) = json.get_mut(at + 1) {
                    *next = b'u';
                    assert_eq!(of(&json), (0, 0, true), "{at} of {len}");
                }
            }
        }
        for byte in 0..=u8::MAX {
            let json = [byte; BLOCK + 1];
            assert_eq!(of(&json), marks_of(&json), "{byte}");
        }
    }

    #[test]
    fn counting_goes_on_after_marks_that_are_no_values() {
        let strings = format!("[\"{}\"", ",[".repeat(BLOCK));
        // Two values: the list and the string.
        assert!(!has_more_values(format!("{strings}]").as_bytes(), 2));
        assert!(has_more_values(format!("{strings}]").as_bytes(), 1));
        assert!(!has_more_values(format!("{strings},1]").as_bytes(), 3));
        assert!(has_more_values(format!("{strings},1]").as_bytes(), 2));
        // What is after them is still found.
        let deep = format!(
            "{strings},{}{}]",
            "[".repeat(MAX_DEPTH),
            "]".repeat(MAX_DEPTH)
        );
        let Err(Refused::Json(err)) = Limited::new(&deep, 200) else {
            panic!("it was not refused");
        };
        assert_eq!(err.kind(), ErrorKind::TooDeep);
        // Too many values are what is wrong, also if the text is too deep or no text.
        for (json, max) in [(deep.as_bytes(), 100), (b"[1,\xff]", 1)] {
            let refused = Limited::from_slice(json, max);
            assert!(matches!(refused, Err(Refused::TooManyValues)), "{max}");
        }
        assert!(matches!(
            Limited::from_slice(b"[1,\xff]", 3),
            Err(Refused::Json(err)) if err.kind() == ErrorKind::Syntax
        ));
    }

    #[test]
    fn values_are_counted() {
        for (json, values) in [
            ("1", 1),
            ("[]", 1),
            (" { } ", 1),
            ("[1]", 2),
            ("[[]]", 2),
            ("[ [ ] , { } ]", 3),
            ("[1,2,3]", 4),
            (r#"{"a":1,"b":[true,null],"c":{}}"#, 6),
            // Nothing in a string counts.
            (r#"{"a,[{":"[,\",{\\"}"#, 2),
            (r#"["\\",","]"#, 3),
        ] {
            assert_eq!(count(json.as_bytes(), usize::MAX), values, "{json}");
            assert!(!has_more_values(json.as_bytes(), values), "{json}");
            assert!(has_more_values(json.as_bytes(), values - 1), "{json}");
        }
    }
}
