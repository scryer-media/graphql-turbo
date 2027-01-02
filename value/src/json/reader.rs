// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads JSON into a [`Document`](crate::Document) without a library.
//!
//! It reads the whole request: what is around the variables with a visitor, and the variables
//! into the document. That is for what nearly every request is: JSON that is within the limits and has what is
//! asked for. Those are checked as it is read, so nothing looks at the text before. It says
//! nothing of why a text is refused, and then [`Limited`](super::Limited) finds that out from
//! the start. So it may refuse a text that could be read, but it never reads one that is to
//! be refused, or as anything else.

use std::{
    cell::Cell,
    fmt::{self, Display, Formatter},
};

use serde_core::{
    Deserialize,
    de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor},
    forward_to_deserialize_any,
};

use super::{DocumentSeed, MAX_DEPTH, check_len};
use crate::{
    Document,
    document::fill::{Filling, Names, Open},
    escape::read::{copy_string, digits, spaces, string_len, ten_to},
};

/// A text of JSON that is read, or refused without a reason. It may still not be JSON.
pub struct Reader<'a> {
    text: &'a str,
    max_values: usize,
    /// Where what is not read yet starts.
    at: Cell<usize>,
    /// How many more values there may be.
    values: Cell<usize>,
    /// How many lists and objects are open that a visitor reads.
    depth: Cell<usize>,
}

impl<'a> Reader<'a> {
    /// `max_values` is that of [`Limited::from_slice`](super::Limited::from_slice).
    #[must_use]
    pub fn new(json: &'a [u8], max_values: usize) -> Option<Self> {
        check_len(json.len()).ok()?;
        Some(Self {
            text: std::str::from_utf8(json).ok()?,
            max_values,
            at: Cell::new(0),
            values: Cell::new(0),
            depth: Cell::new(0),
        })
    }

    /// For a value in the text that is kept as a [`Document`]. It reads the value that the
    /// visitor of [`read`](Self::read) is at, from this text and from nothing else.
    #[must_use]
    pub fn document_seed(&self) -> DocumentSeed<'_> {
        DocumentSeed::of_reader(self)
    }

    /// Reads a JSON text with a visitor. `None` if that is not what the text is, if it is past
    /// a limit, or if the visitor returns an error.
    pub fn read<V: Visitor<'a>>(&self, visitor: V) -> Option<V::Value> {
        self.whole(|value| value.deserialize_any(visitor))
    }

    /// Reads a value of any type. `None` is as for [`read`](Self::read).
    #[must_use]
    pub fn parse<T: Deserialize<'a>>(&self) -> Option<T> {
        self.whole(|value| T::deserialize(value))
    }

    fn whole<T>(&self, read: impl FnOnce(Value<'_, 'a>) -> Result<T, Refusal>) -> Option<T> {
        self.at.set(0);
        self.values.set(self.max_values);
        self.depth.set(0);
        let value = read(Value(self)).ok()?;
        // Nothing but spaces may come after it.
        (self.peek().is_none() && self.at.get() == self.text.len()).then_some(value)
    }

    pub(super) fn text(&self) -> &'a str {
        self.text
    }

    /// Reads the value that comes next. `is_alone` is that of [`Filling::new`].
    pub(super) fn document(&self, is_alone: bool) -> Option<Document> {
        let mut filling = Filling::new(self.text.len().saturating_sub(self.at.get()), is_alone);
        self.value(&mut filling)?;
        filling.finish().map(|(document, _)| document)
    }

    /// Reads a text that is a [`Document`] as a whole.
    #[cfg(test)]
    pub(crate) fn only_document(&self) -> Option<Document> {
        self.whole(|_| self.document(true).ok_or(Refusal))
    }

    /// Reads a value that is in what a visitor reads.
    fn value<S: Sink>(&self, into: &mut S) -> Option<()> {
        self.with(|cursor| cursor.value(into, self.depth.get()))
    }

    #[inline]
    fn with<T>(&self, read: impl FnOnce(&mut Cursor<'a>) -> T) -> T {
        let mut cursor = Cursor {
            text: self.text,
            at: self.at.get(),
            values: self.values.get(),
        };
        let value = read(&mut cursor);
        self.at.set(cursor.at);
        self.values.set(cursor.values);
        value
    }

    /// The byte after the spaces that come next, which is not read yet.
    fn peek(&self) -> Option<u8> {
        self.with(Cursor::peek)
    }

    fn word<const LEN: usize>(&self, word: &[u8; LEN]) -> Result<(), Refusal> {
        self.with(|cursor| cursor.word(word)).ok_or(Refusal)
    }

    /// Reads a string that is a value or a name, whose quote comes next.
    fn string<V: Visitor<'a>>(&self, visitor: V) -> Result<V::Value, Refusal> {
        let start = self.at.get() + 1;
        let rest = self.text.get(start..).ok_or(Refusal)?;
        let plain = rest.get(..string_len(rest.as_bytes())).ok_or(Refusal)?;
        if rest.as_bytes().get(plain.len()) == Some(&b'"') {
            self.at.set(start + plain.len() + 1);
            return visitor.visit_borrowed_str(plain);
        }
        let mut text = String::new();
        (self.with(|cursor| cursor.string(&mut text))).ok_or(Refusal)?;
        visitor.visit_string(text)
    }

    /// Reads an object whose bracket comes next.
    fn fields<V: Visitor<'a>>(&self, visitor: V) -> Result<V::Value, Refusal> {
        self.within(b'}', |fields| visitor.visit_map(fields))
    }

    /// Reads a list whose bracket comes next.
    fn items<V: Visitor<'a>>(&self, visitor: V) -> Result<V::Value, Refusal> {
        self.within(b']', |items| visitor.visit_seq(items))
    }

    fn within<T>(
        &self,
        end: u8,
        read: impl FnOnce(&mut Within<'_, 'a>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let depth = self.depth.get();
        if depth >= MAX_DEPTH {
            return Err(Refusal);
        }
        self.with(Cursor::count).ok_or(Refusal)?;
        self.depth.set(depth + 1);
        self.at.set(self.at.get() + 1);
        let mut within = Within {
            of: self,
            end,
            is_first: true,
            has_ended: false,
        };
        let value = read(&mut within)?;
        // A visitor may stop before it has seen that there is nothing more.
        if within.next()?.is_some() {
            return Err(Refusal);
        }
        self.depth.set(depth);
        Ok(value)
    }
}

/// The text is not read. There is no reason with it, as what finds it out does not need one.
#[derive(Debug)]
struct Refusal;

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("the JSON is refused")
    }
}

impl std::error::Error for Refusal {}

impl de::Error for Refusal {
    fn custom<T: Display>(_: T) -> Self {
        Self
    }
}

/// A list or an object that a visitor reads.
struct Within<'r, 'a> {
    of: &'r Reader<'a>,
    /// The bracket that it ends with.
    end: u8,
    is_first: bool,
    has_ended: bool,
}

impl Within<'_, '_> {
    /// Reads what is before the next item or field. `None` if there is none.
    fn next(&mut self) -> Result<Option<u8>, Refusal> {
        if self.has_ended {
            return Ok(None);
        }
        let mut byte = self.of.peek().ok_or(Refusal)?;
        if byte == self.end {
            self.of.at.set(self.of.at.get() + 1);
            self.has_ended = true;
            return Ok(None);
        }
        if !self.is_first {
            if byte != b',' {
                return Err(Refusal);
            }
            self.of.at.set(self.of.at.get() + 1);
            byte = self.of.peek().ok_or(Refusal)?;
        }
        self.is_first = false;
        Ok(Some(byte))
    }
}

impl<'a> SeqAccess<'a> for Within<'_, 'a> {
    type Error = Refusal;

    fn next_element_seed<T: DeserializeSeed<'a>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Refusal> {
        match self.next()? {
            Some(_) => seed.deserialize(Value(self.of)).map(Some),
            None => Ok(None),
        }
    }
}

impl<'a> MapAccess<'a> for Within<'_, 'a> {
    type Error = Refusal;

    fn next_key_seed<K: DeserializeSeed<'a>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Refusal> {
        match self.next()? {
            Some(b'"') => seed.deserialize(Name(self.of)).map(Some),
            Some(_) => Err(Refusal),
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'a>>(&mut self, seed: V) -> Result<V::Value, Refusal> {
        (self.of.with(Cursor::colon)).ok_or(Refusal)?;
        seed.deserialize(Value(self.of))
    }
}

/// The name of a field, whose quote comes next.
struct Name<'r, 'a>(&'r Reader<'a>);

impl<'de> Deserializer<'de> for Name<'_, 'de> {
    type Error = Refusal;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refusal> {
        self.0.string(visitor)
    }

    /// As the libraries do it, which tells a name of the text from one that they make up.
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Refusal> {
        visitor.visit_newtype_struct(self)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct seq tuple tuple_struct map struct enum
        identifier ignored_any
    }
}

/// The value that comes next, after any spaces. What reads it is handed what is there,
/// whatever it asks for.
struct Value<'r, 'a>(&'r Reader<'a>);

impl<'de> Deserializer<'de> for Value<'_, 'de> {
    type Error = Refusal;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refusal> {
        let Self(reader) = self;
        let byte = reader.peek().ok_or(Refusal)?;
        match byte {
            b'{' => return reader.fields(visitor),
            b'[' => return reader.items(visitor),
            _ => reader.with(Cursor::count).ok_or(Refusal)?,
        }
        match byte {
            b'"' => reader.string(visitor),
            b'-' | b'0'..=b'9' => match reader.with(Cursor::number).ok_or(Refusal)? {
                Number::Unsigned(value) => visitor.visit_u64(value),
                Number::Negative(value) => visitor.visit_i64(value),
                Number::Float(value) => visitor.visit_f64(value),
            },
            b'n' => {
                reader.word(b"null")?;
                visitor.visit_unit()
            }
            b't' => {
                reader.word(b"true")?;
                visitor.visit_bool(true)
            }
            b'f' => {
                reader.word(b"false")?;
                visitor.visit_bool(false)
            }
            _ => Err(Refusal),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refusal> {
        if self.0.peek() != Some(b'n') {
            return visitor.visit_some(self);
        }
        self.0.with(Cursor::count).ok_or(Refusal)?;
        self.0.word(b"null")?;
        visitor.visit_none()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Refusal> {
        visitor.visit_newtype_struct(self)
    }

    /// Nothing is made of the value, but it is looked at as any other.
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refusal> {
        self.0.value(&mut Nothing).ok_or(Refusal)?;
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        unit unit_struct seq tuple tuple_struct map struct enum identifier
    }
}

/// A number as the libraries tell them apart. That of a text is always finite.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Number {
    Unsigned(u64),
    /// Less than zero.
    Negative(i64),
    /// One with a point or an exponent, `-0`, and an integer that does not fit.
    Float(f64),
}

/// What the values go into.
trait Sink {
    type Open: Copy;
    type Names: Default;

    fn null(&mut self);
    fn boolean(&mut self, value: bool);
    fn number(&mut self, number: Number);
    /// Reads a string whose quote comes next.
    fn text(&mut self, cursor: &mut Cursor<'_>) -> Option<()>;
    /// The same for the name of a field.
    fn name(&mut self, cursor: &mut Cursor<'_>, names: &mut Self::Names) -> Option<()>;
    fn open(&mut self, depth: usize) -> Option<Self::Open>;
    fn close_list(&mut self, open: Self::Open, len: usize);
    fn close_object(&mut self, open: Self::Open, len: usize, names: Self::Names);
}

impl Sink for Filling {
    type Open = Open;
    type Names = Names;

    #[inline(always)]
    fn null(&mut self) {
        self.null();
    }

    #[inline(always)]
    fn boolean(&mut self, value: bool) {
        self.boolean(value);
    }

    #[inline(always)]
    fn number(&mut self, number: Number) {
        match number {
            Number::Unsigned(value) => self.unsigned(value),
            Number::Negative(value) => self.signed(value),
            Number::Float(value) => {
                self.float(value);
            }
        }
    }

    #[inline(always)]
    fn text(&mut self, cursor: &mut Cursor<'_>) -> Option<()> {
        self.text_by(|text| cursor.string(text)).map(|_| ())
    }

    #[inline(always)]
    fn name(&mut self, cursor: &mut Cursor<'_>, names: &mut Names) -> Option<()> {
        names.add(self.text_by(|text| cursor.string(text))?);
        Some(())
    }

    #[inline(always)]
    fn open(&mut self, depth: usize) -> Option<Open> {
        self.open(depth)
    }

    #[inline(always)]
    fn close_list(&mut self, open: Open, len: usize) {
        self.close_list(open, len);
    }

    #[inline(always)]
    fn close_object(&mut self, open: Open, len: usize, names: Names) {
        self.close_object(open, len, names);
    }
}

/// For values that nothing is kept of.
struct Nothing;

impl Sink for Nothing {
    type Open = ();
    type Names = ();

    fn null(&mut self) {}

    fn boolean(&mut self, _: bool) {}

    fn number(&mut self, _: Number) {}

    fn text(&mut self, cursor: &mut Cursor<'_>) -> Option<()> {
        cursor.at += 1;
        loop {
            cursor.at += string_len(cursor.rest());
            match cursor.piece()? {
                Piece::End => return Some(()),
                Piece::Escaped(_) => {}
            }
        }
    }

    fn name(&mut self, cursor: &mut Cursor<'_>, (): &mut ()) -> Option<()> {
        self.text(cursor)
    }

    fn open(&mut self, depth: usize) -> Option<()> {
        (depth < MAX_DEPTH).then_some(())
    }

    fn close_list(&mut self, (): (), _: usize) {}

    fn close_object(&mut self, (): (), _: usize, (): ()) {}
}

/// Where in the text it is read. All of its methods give `None` for what is refused, and
/// then nothing may be read after it.
struct Cursor<'a> {
    text: &'a str,
    at: usize,
    /// How many more values there may be.
    values: usize,
}

/// What comes after the bytes of a string that are as they are in the text.
enum Piece {
    End,
    Escaped(char),
}

/// Integers up to this one are all floats too.
const MAX_EXACT: u64 = 1 << 53;

/// Whether the result of a division is rounded once. The x87 rounds it again when it is
/// stored.
const ROUNDS_ONCE: bool = cfg!(any(not(target_arch = "x86"), target_feature = "sse2"));

impl Cursor<'_> {
    #[inline(always)]
    fn byte(&self, at: usize) -> Option<u8> {
        self.text.as_bytes().get(at).copied()
    }

    /// The bytes that are not read yet.
    #[inline(always)]
    fn rest(&self) -> &[u8] {
        self.text.as_bytes().get(self.at..).unwrap_or_default()
    }

    /// Reads past spaces, and gives the byte after them without reading it.
    #[inline(always)]
    fn peek(&mut self) -> Option<u8> {
        let byte = self.byte(self.at)?;
        if byte > b' ' {
            return Some(byte);
        }
        self.peek_after_spaces()
    }

    #[inline(never)]
    fn peek_after_spaces(&mut self) -> Option<u8> {
        self.at += spaces(self.rest());
        self.byte(self.at)
    }

    /// Takes one from the values that there may be.
    #[inline(always)]
    fn count(&mut self) -> Option<()> {
        self.values = self.values.checked_sub(1)?;
        Some(())
    }

    #[inline(always)]
    fn colon(&mut self) -> Option<()> {
        if self.peek()? != b':' {
            return None;
        }
        self.at += 1;
        Some(())
    }

    /// Reads a value that is in `depth` lists and objects.
    ///
    /// This is part of what reads a list or an object, which calls itself for each level. Of
    /// those there are [`MAX_DEPTH`] at most.
    #[inline(always)]
    fn value<S: Sink>(&mut self, into: &mut S, depth: usize) -> Option<()> {
        let byte = self.peek()?;
        self.count()?;
        match byte {
            b'"' => into.text(self),
            b'-' | b'0'..=b'9' => {
                into.number(self.number()?);
                Some(())
            }
            b'{' => self.object(into, depth),
            b'[' => self.list(into, depth),
            b'n' => {
                self.word(b"null")?;
                into.null();
                Some(())
            }
            b't' => {
                self.word(b"true")?;
                into.boolean(true);
                Some(())
            }
            b'f' => {
                self.word(b"false")?;
                into.boolean(false);
                Some(())
            }
            _ => None,
        }
    }

    #[inline(always)]
    fn word<const LEN: usize>(&mut self, word: &[u8; LEN]) -> Option<()> {
        if self.rest().first_chunk() != Some(word) {
            return None;
        }
        self.at += LEN;
        Some(())
    }

    #[inline(never)]
    fn list<S: Sink>(&mut self, into: &mut S, depth: usize) -> Option<()> {
        let open = into.open(depth)?;
        self.at += 1;
        let mut len = 0;
        if self.peek()? != b']' {
            loop {
                self.value(into, depth + 1)?;
                len += 1;
                match self.peek()? {
                    b',' => self.at += 1,
                    b']' => break,
                    _ => return None,
                }
            }
        }
        self.at += 1;
        into.close_list(open, len);
        Some(())
    }

    #[inline(never)]
    fn object<S: Sink>(&mut self, into: &mut S, depth: usize) -> Option<()> {
        let open = into.open(depth)?;
        self.at += 1;
        let (mut len, mut names) = (0, S::Names::default());
        if self.peek()? != b'}' {
            loop {
                if self.peek()? != b'"' {
                    return None;
                }
                into.name(self, &mut names)?;
                self.colon()?;
                self.value(into, depth + 1)?;
                len += 1;
                match self.peek()? {
                    b',' => self.at += 1,
                    b'}' => break,
                    _ => return None,
                }
            }
        }
        self.at += 1;
        into.close_object(open, len, names);
        Some(())
    }

    /// Appends what is in the string whose quote comes next.
    #[inline(always)]
    fn string(&mut self, out: &mut String) -> Option<()> {
        self.at = copy_string(self.text, self.at + 1, out);
        if self.byte(self.at)? == b'"' {
            self.at += 1;
            return Some(());
        }
        self.string_with_escapes(out)
    }

    /// The rest of a string from an escape on, or from what may not be in one.
    #[inline(never)]
    fn string_with_escapes(&mut self, out: &mut String) -> Option<()> {
        loop {
            match self.piece()? {
                Piece::End => return Some(()),
                Piece::Escaped(character) => out.push(character),
            }
            self.at = copy_string(self.text, self.at, out);
        }
    }

    /// Reads the byte that a string stops at, and an escape to its end.
    #[inline(always)]
    fn piece(&mut self) -> Option<Piece> {
        match self.byte(self.at)? {
            b'"' => {
                self.at += 1;
                return Some(Piece::End);
            }
            b'\\' => {}
            _ => return None,
        }
        let character = match self.byte(self.at + 1)? {
            byte @ (b'"' | b'\\' | b'/') => char::from(byte),
            b'n' => '\n',
            b't' => '\t',
            b'r' => '\r',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'u' => return self.unicode().map(Piece::Escaped),
            _ => return None,
        };
        self.at += 2;
        Some(Piece::Escaped(character))
    }

    /// Reads an escape with the number of a character, or the two that are one character
    /// together. Half of such a pair is none.
    #[inline(never)]
    fn unicode(&mut self) -> Option<char> {
        let first = self.unit()?;
        if let Some(character) = char::from_u32(u32::from(first)) {
            return Some(character);
        }
        let pair = [first, self.unit()?];
        char::decode_utf16(pair).next()?.ok()
    }

    /// Reads a backslash, an `u` and four digits.
    fn unit(&mut self) -> Option<u16> {
        let [b'\\', b'u', digits @ ..] = self.rest().first_chunk::<6>()? else {
            return None;
        };
        let unit = digits.iter().try_fold(0, |unit, digit| {
            Some(unit << 4 | char::from(*digit).to_digit(16)?)
        })?;
        self.at += 6;
        u16::try_from(unit).ok()
    }

    #[inline(always)]
    fn number(&mut self) -> Option<Number> {
        let start = self.at;
        let is_negative = self.byte(start) == Some(b'-');
        self.at += usize::from(is_negative);
        let whole = digits(self.rest());
        if whole.len == 0 || (whole.len > 1 && self.byte(self.at) == Some(b'0')) {
            return None;
        }
        self.at += whole.len;
        let mut places = 0;
        match self.byte(self.at) {
            Some(b'.') => {
                self.at += 1;
                let fraction = digits(self.rest());
                if fraction.len == 0 {
                    return None;
                }
                self.at += fraction.len;
                places = fraction.len;
                let has_exponent = matches!(self.byte(self.at), Some(b'e' | b'E'));
                // That many digits fit, and both numbers of the division are exact.
                if ROUNDS_ONCE
                    && !has_exponent
                    && whole.len + places <= 19
                    && let Some(tens) = ten_to(places)
                {
                    let all = whole.value * tens + fraction.value;
                    if all <= MAX_EXACT {
                        let value = all as f64 / tens as f64;
                        return Some(Number::Float(if is_negative { -value } else { value }));
                    }
                }
            }
            Some(b'e' | b'E') => {}
            _ if whole.len <= 19 => {
                if !is_negative {
                    return Some(Number::Unsigned(whole.value));
                }
                // A zero with a sign is a float.
                if whole.value != 0
                    && let Some(value) = 0_i64.checked_sub_unsigned(whole.value)
                {
                    return Some(Number::Negative(value));
                }
            }
            _ => {}
        }
        self.long_number(start, places)
    }

    /// Reads the exponent of a number, if it has one, and makes the number of the text from
    /// `start` on.
    #[inline(never)]
    fn long_number(&mut self, start: usize, places: usize) -> Option<Number> {
        let mut is_float = places > 0;
        if let Some(b'e' | b'E') = self.byte(self.at) {
            is_float = true;
            self.at += 1;
            self.at += usize::from(matches!(self.byte(self.at), Some(b'+' | b'-')));
            let exponent = digits(self.rest());
            if exponent.len == 0 {
                return None;
            }
            self.at += exponent.len;
        }
        let text = self.text.get(start..self.at)?;
        if !is_float && let Ok(value) = text.parse() {
            return Some(Number::Unsigned(value));
        }
        let value: f64 = text.parse().ok()?;
        value.is_finite().then_some(Number::Float(value))
    }
}

#[cfg(test)]
mod tests;
