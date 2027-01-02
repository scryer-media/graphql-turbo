// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a text of JSON is refused for before a library reads it.
//!
//! One pass counts the bytes that matter to any of the limits. Few texts have enough of
//! them, and only those are looked at a byte at a time.

use std::cell::Cell;

use serde_core::de::{self, Deserialize, DeserializeSeed, Deserializer, Visitor};

use super::{Error, ErrorKind, MAX_DEPTH, Result, check, check_len, engine};
use crate::{
    Document,
    document::fill::{self, Filling, Found},
    escape::Utf8,
};

/// A text of JSON that is within the limits, but for how deep it is. That is found out when it
/// is read. It may still not be JSON.
pub struct Limited<'a> {
    pub(super) text: &'a str,
    /// How many starts of lists and objects it has, with those in strings. It can be no
    /// deeper.
    opens: usize,
    /// What was found out of the lists and objects that are in a [`Document`] since it is
    /// read: how many there are in all of them, and the deepest.
    kept: Cell<Found>,
    /// Whether it is known that the text is not too deep.
    is_shallow: Cell<bool>,
}

/// Reads a value into a [`Document`].
#[derive(Clone, Copy)]
pub struct DocumentSeed<'a> {
    of: &'a Limited<'a>,
    /// How much of the text is left where the value is, if that is known, and all of it
    /// otherwise.
    len: usize,
    /// Whether it is for one value, which is most of the text then, or for many.
    is_alone: bool,
}

impl<'a> DocumentSeed<'a> {
    /// For one of many values.
    #[must_use]
    pub fn of_many(self) -> Self {
        let is_alone = false;
        Self { is_alone, ..self }
    }

    /// For the value of a member. `name` is that of the member, where it is in the text.
    ///
    /// It is `None` if the text shows that the value is `null` or an object without fields,
    /// for which a [`Document`] is a waste. That is a hint: what is there still has to be
    /// read.
    #[must_use]
    pub fn after(self, name: &str) -> Option<Self> {
        let text = self.of.text;
        let end = (name.as_ptr().addr())
            .checked_sub(text.as_ptr().addr())
            .and_then(|start| start.checked_add(name.len()));
        let Some(after) = end.and_then(|end| text.as_bytes().get(end..)) else {
            return Some(self);
        };
        let value = after
            .strip_prefix(b"\"")
            .and_then(|rest| rest.trim_ascii_start().strip_prefix(b":"))
            .map(<[u8]>::trim_ascii_start);
        let is_none = match value {
            Some([b'{', fields @ ..]) => fields.trim_ascii_start().starts_with(b"}"),
            Some(value) => value.starts_with(b"null"),
            None => false,
        };
        let len = after.len();
        (!is_none).then_some(Self { len, ..self })
    }
}

impl DocumentSeed<'_> {
    /// For what is read as anything else from the same text, before it is: what reads that
    /// may go deeper than a [`Document`] is.
    ///
    /// # Errors
    ///
    /// If the text is too deep. What reads the text says so then.
    #[inline]
    pub fn check_depth<E: de::Error>(&self) -> std::result::Result<(), E> {
        if self.of.is_too_deep() {
            return Err(fill::too_deep());
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for DocumentSeed<'_> {
    type Value = Document;

    #[inline]
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Document, D::Error> {
        let filling = Filling::new(self.len, self.is_alone);
        let (document, found) = fill::read(deserializer, filling)?;
        let kept = self.of.kept.get();
        self.of.kept.set(Found {
            containers: kept.containers.saturating_add(found.containers),
            depth: kept.depth.max(found.depth),
        });
        Ok(document)
    }
}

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
        let mut bytes = Utf8::unasked(text.as_bytes());
        let marks = Marks::of(&mut bytes, max_values).ok_or(Refused::TooManyValues)?;
        marks.check(text.as_bytes()).map_err(Refused::Json)?;
        Ok(Self::of(text, &marks))
    }

    /// [`Limited::new`] for bytes.
    ///
    /// # Errors
    ///
    /// Those of [`Limited::new`], and when the bytes are not UTF-8.
    pub fn from_slice(json: &'a [u8], max_values: usize) -> Result<Self, Refused> {
        let mut bytes = Utf8::new(json);
        let marks = Marks::of(&mut bytes, max_values).ok_or(Refused::TooManyValues)?;
        let Some(text) = bytes.finish() else {
            return Err(Refused::Json(Error::refused(json, 0, 0)));
        };
        marks.check(json).map_err(Refused::Json)?;
        Ok(Self::of(text, &marks))
    }

    /// [`Limited::from_slice`] for a text that may have any number of values.
    ///
    /// # Errors
    ///
    /// When the bytes are not UTF-8, or past a limit.
    pub fn with_any_values(json: &'a [u8]) -> Result<Self> {
        Self::from_slice(json, usize::MAX).map_err(|refused| match refused {
            // No text has that many.
            Refused::TooManyValues => Error::refused(json, 0, 0),
            Refused::Json(err) => err,
        })
    }

    fn of(text: &'a str, marks: &Marks) -> Self {
        Self {
            text,
            opens: marks.opens,
            kept: Cell::default(),
            is_shallow: Cell::new(marks.opens <= MAX_DEPTH),
        }
    }

    /// For a value in the text that is kept as a [`Document`]. What reads the text with it is
    /// for [`read_kept`](Self::read_kept).
    #[must_use]
    pub fn document_seed(&self) -> DocumentSeed<'_> {
        DocumentSeed {
            of: self,
            len: self.text.len(),
            is_alone: true,
        }
    }

    /// Checks that the text is not too deep.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::TooDeep`], or what is wrong with the text before it is too deep.
    pub fn check_depth(&self) -> Result<()> {
        if self.is_too_deep() {
            return Err(refused(self.text.as_bytes(), ErrorKind::TooDeep));
        }
        Ok(())
    }

    /// It is known how many lists and objects are kept, and how deep they are. In most texts
    /// there are few others, which can be around them, and then nothing has to look at the
    /// text for it.
    fn is_too_deep(&self) -> bool {
        if self.is_shallow.get() {
            return false;
        }
        let kept = self.kept.get();
        let others = self.opens.saturating_sub(kept.containers);
        let is_shallow = others.saturating_add(kept.depth) <= MAX_DEPTH
            || !check::is_too_deep(self.text.as_bytes());
        self.is_shallow.set(is_shallow);
        !is_shallow
    }

    /// Reads a value from the text.
    ///
    /// # Errors
    ///
    /// Those of [`from_str`](super::from_str).
    pub fn parse<T: Deserialize<'a>>(&self) -> Result<T> {
        self.check_depth()?;
        super::read_text(self.text)
    }

    /// Reads a JSON object or list with a visitor.
    ///
    /// # Errors
    ///
    /// Those of [`from_str_with`](super::from_str_with).
    pub fn read<V: Visitor<'a>>(&self, visitor: V) -> Result<V::Value> {
        self.check_depth()?;
        super::read_with(self.text, visitor)
    }

    /// The same with a visitor that keeps what may be large in the text with the
    /// [`document_seed`](Self::document_seed). How deep the text is comes out as it is read.
    ///
    /// # Errors
    ///
    /// As above. For an error of the visitor it may be that the text is too deep as well,
    /// which [`check_depth`](Self::check_depth) tells.
    pub fn read_kept<V: Visitor<'a>>(&self, visitor: V) -> Result<V::Value> {
        // What was read before is the same text again.
        self.kept.take();
        let value = super::read_with(self.text, visitor)?;
        self.check_depth()?;
        Ok(value)
    }
}

/// Goes through the text to find out how deep it is.
#[inline(never)]
fn check_depth(json: &[u8]) -> Result<()> {
    if check::is_too_deep(json) {
        return Err(refused(json, ErrorKind::TooDeep));
    }
    Ok(())
}

/// What comes first is what is wrong.
#[cold]
fn refused(json: &[u8], kind: ErrorKind) -> Error {
    check(json).err().unwrap_or_else(|| Error::new(kind))
}

/// Refuses what one library would read and the other would not.
pub(super) fn check_limits(json: &[u8]) -> Result<()> {
    // No text has that many values.
    match Marks::of(&mut Utf8::unasked(json), usize::MAX) {
        Some(marks) => {
            marks.check(json)?;
            match marks.opens > MAX_DEPTH {
                true => check_depth(json),
                false => Ok(()),
            }
        }
        None => Ok(()),
    }
}

/// Whether a text of JSON has more than `max` values, those in lists and objects and the
/// lists and objects themselves.
///
/// For what is not JSON the answer means nothing, and reading it finds that out.
#[must_use]
pub fn has_more_values(json: &[u8], max: usize) -> bool {
    // One byte for each, and one between two of them.
    json.len() / 2 >= max && Marks::of(&mut Utf8::unasked(json), max).is_none()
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

/// How many blocks a text has at least of which each is looked at for a string.
const FEW: usize = 4;

impl Marks {
    /// `None` if there are more than `max_values` values, as soon as that is known.
    fn of(bytes: &mut Utf8<'_>, max_values: usize) -> Option<Self> {
        const { assert!(BLOCK <= u8::MAX as usize) }
        let json = bytes.rest();
        // One byte for each value, and one between two of them.
        let mut enough = match json.len() / 2 < max_values {
            true => usize::MAX,
            false => max_values,
        };
        let mut marks = Self::default();
        // Each byte is seen with the one after it, so the last one is left.
        let mut blocks = 0;
        while let Some((block, next, has_mark)) = bytes.block::<BLOCK>(is_mark) {
            // Most of a long string has none, and this is less work than to count.
            if has_mark {
                marks.add(block, next);
            }
            // The rest of a long string is no matter to a limit. Whether this is one takes
            // longer than to count what few blocks have.
            blocks += 1;
            if (!has_mark || blocks > FEW) && bytes.rest().first_chunk().is_some_and(is_in_string) {
                bytes.skip();
            }
            // A value comes after each of them, except in what is empty.
            if marks.opens + marks.commas >= enough {
                if count(json, max_values) > max_values {
                    return None;
                }
                enough = usize::MAX;
            }
        }
        // The rest is shorter than a block, and has one byte that none comes after.
        let rest = bytes.rest();
        marks.add(rest, rest.get(1..).unwrap_or_default());
        if let Some(last) = rest.last() {
            marks.opens += usize::from(is_open(*last));
            marks.commas += usize::from(*last == b',');
        }
        let is_past = marks.opens + marks.commas >= enough && count(json, max_values) > max_values;
        (!is_past).then_some(marks)
    }

    /// Checks that the text which these are of is within the limits, but for how deep it is.
    #[inline]
    fn check(&self, json: &[u8]) -> Result<()> {
        check_len(json.len())?;
        if self.has_unicode_escape && engine::has_bad_escape(json) {
            return Err(refused(json, ErrorKind::Syntax));
        }
        Ok(())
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

/// Whether it is a comma, one of `[{` or, as it costs nothing more, one of `\|`.
#[inline(always)]
fn is_mark(byte: u8) -> bool {
    let is_open_or_next = (byte | 0x20).wrapping_sub(b'{') <= 1;
    is_open_or_next | (byte == b',')
}

/// Whether bytes of JSON are all in a string. For what is not JSON this may be true as
/// well, and then a library stops before the end of them.
///
/// Outside of a string there is a comma between two words, of which `false` is the
/// longest one, and a number has one letter at most.
#[inline]
fn is_in_string(bytes: &[u8; 16]) -> bool {
    let (letters, others) = bytes.iter().fold((0_u8, 0_u8), |(letters, others), byte| {
        let is_letter = (*byte | 0x20).wrapping_sub(b'a') < 26 || !byte.is_ascii();
        let ends = matches!(byte, b'"' | ..0x20) || is_mark(*byte);
        (letters + u8::from(is_letter), others | u8::from(ends))
    });
    letters > 5 && others == 0
}

/// Whether it is `[` or `{`.
#[inline(always)]
fn is_open(byte: u8) -> bool {
    byte | 0x20 == b'{'
}

/// How many values there are, or more than `max`.
fn count(json: &[u8], max: usize) -> usize {
    let mut values = 1;
    let mut rest = json;
    // A list or object was just opened, which may have nothing in it.
    let mut is_open = false;
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        match byte {
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            b']' | b'}' => is_open = false,
            _ if std::mem::take(&mut is_open) => values += 1,
            _ => {}
        }
        match byte {
            b'[' | b'{' => is_open = true,
            b',' => values += 1,
            b'"' => rest = check::after_string(rest),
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
    fn a_member_without_a_value_to_keep_is_seen() {
        let seen = |text: &str, name: std::ops::Range<usize>| {
            let of = Limited::new(text, usize::MAX).unwrap();
            of.document_seed().after(&text[name]).is_none()
        };
        for (value, expected) in [
            ("{}", true),
            (" { \n\t\r } ", true),
            ("null", true),
            (r#"{"b":1}"#, false),
            ("[]", false),
            ("0", false),
            (r#""null""#, false),
            (r#""{}""#, false),
        ] {
            assert_eq!(seen(&format!(r#"{{"a":{value}}}"#), 2..3), expected);
            assert_eq!(seen(&format!(r#"{{"a" :{value}}}"#), 2..3), expected);
        }
        // A name at the end of the text, a part of a name, and one that is somewhere else.
        assert!(!seen(r#"{"a"#, 2..3));
        assert!(!seen(r#"{"ab":{}}"#, 2..3));
        let text = Limited::new(r#"{"a":{}}"#, usize::MAX).unwrap();
        assert!(text.document_seed().after(&"a".to_owned()).is_some());
        assert!(text.document_seed().after("").is_some());
    }

    #[test]
    fn every_mark_is_counted_wherever_it_is() {
        let of = |json: &[u8]| {
            let marks = Marks::of(&mut Utf8::new(json), usize::MAX).unwrap();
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
        let err = Limited::new(&deep, 200)
            .unwrap()
            .parse::<crate::ConstValue>()
            .unwrap_err();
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

    /// What a long string is skipped for: nothing in it counts, and all after it does.
    #[test]
    fn a_long_string_has_no_marks() {
        let of = |json: &str| {
            let mut bytes = Utf8::new(json.as_bytes());
            let marks = Marks::of(&mut bytes, usize::MAX).unwrap();
            assert_eq!(bytes.finish(), Some(json));
            (marks.opens, marks.commas, marks.has_unicode_escape)
        };
        let word = "abcdefghijklmnop";
        for letters in ["a", "é", "€"] {
            let long = letters.repeat(3 * BLOCK);
            // The second block has no mark, so the rest of the string is skipped.
            let string = format!("[\"{long}{}", ",[".repeat(9));
            assert_eq!(of(&format!("{string}\"")), (1, 0, false));
            // It ends at the quote, and an escape is seen.
            let after = ",[".repeat(BLOCK);
            let (opens, commas, _) = of(&format!("{string}\"{after}"));
            assert_eq!((opens, commas), (1 + BLOCK, BLOCK), "{letters}");
            assert!(of(&format!("{string}\\u0041{long}\"")).2);
            let kept = of(&format!("{string}\\\"{word}{}\"", ",[".repeat(BLOCK)));
            assert!(!kept.2);
        }
        // Words, but not in a string: all of them count.
        let words = "[true,null,false,1e5],".repeat(BLOCK);
        assert_eq!(of(&words), (BLOCK, 4 * BLOCK, false));
        let spaces = format!("{}true", " ".repeat(15));
        let lists = format!("[{spaces}],").repeat(BLOCK);
        assert_eq!(of(&lists), (BLOCK, BLOCK, false));
        // What is no JSON is not read any further than to where it is wrong.
        let wrong = format!("[{}{}", "a".repeat(2 * BLOCK), "[".repeat(1000));
        let err = Limited::with_any_values(wrong.as_bytes()).err();
        assert!(err.is_none_or(|err| err.kind() == ErrorKind::Syntax));
        let err = super::super::from_str::<crate::ConstValue>(&wrong).unwrap_err();
        assert_eq!((err.kind(), err.column()), (ErrorKind::Syntax, 2));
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
