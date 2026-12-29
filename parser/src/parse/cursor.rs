// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads tokens.

use std::iter;

use graphql_turbo_value::{Name, Number, ParseNumberError};

use super::{ItemBudget, Lists, budget::Counted};
use crate::{
    Error, Expected, Result, SyntaxError,
    pos::{Pos, Positioned},
};

/// What a byte can be. A byte is in as many classes as it has bits.
mod class {
    /// Begins a name.
    pub(super) const NAME_START: u8 = 1;
    /// Is ignored between tokens, and one column wide.
    pub(super) const BLANK: u8 = 4;
    /// Begins something that is ignored between tokens.
    pub(super) const IGNORED: u8 = 16;
    /// Is one column wide in a string or comment, and does not end it.
    pub(super) const PLAIN: u8 = 8;

    pub(super) static OF: [u8; 256] = {
        let mut of = [0; 256];
        let mut byte = 0;
        while byte < 128 {
            let char = byte as u8;
            if char.is_ascii_alphabetic() || char == b'_' {
                of[byte] |= NAME_START;
            }
            if matches!(char, b' ' | b',' | b'\t') {
                of[byte] |= BLANK;
            }
            if !matches!(char, b'"' | b'\\' | b'\n' | b'\r') {
                of[byte] |= PLAIN;
            }
            if matches!(char, b' ' | b',' | b'\t' | b'\n' | b'\r' | b'#') {
                of[byte] |= IGNORED;
            }
            byte += 1;
        }
        // The first byte of a byte order mark.
        of[0xEF] |= IGNORED;
        of
    };
}

fn is(byte: u8, class: u8) -> bool {
    class::OF[usize::from(byte)] & class != 0
}

/// Whether this is one of the later bytes of a character, which counts as one
/// column.
fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

#[cold]
fn syntax_error(kind: SyntaxError, pos: Pos) -> Error {
    Error::Syntax { kind, pos }
}

/// Every method that reads a token also skips the ignored characters after it,
/// so the cursor always stands on a token or at the end.
pub(super) struct Cursor<'a> {
    input: &'a str,
    /// The offset of the next token.
    at: usize,
    /// The line that the next token is in. A line ends with a line feed, with a
    /// carriage return, or with both in this order.
    line: u32,
    /// The offset that column 1 of the line would have if all of its
    /// characters up to the next token were one byte long.
    line_start: usize,
    names: Names,
    pub(super) budget: ItemBudget,
    /// The lists that are not read to their end yet.
    pub(super) lists: Lists,
}

/// A name as it stands in the text.
#[derive(Clone, Copy)]
pub(super) struct Word<'a> {
    pub(super) text: &'a str,
    start: Start,
}

/// The first eight bytes of a name, or all of them with zeros after, and its
/// length. It is all of a name of up to eight bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Start {
    bytes: u64,
    len: usize,
}

/// How many of the eight bytes of a number, from the lowest on, can be in a
/// name.
fn name_bytes(bytes: u64) -> usize {
    const fn each(byte: u8) -> u64 {
        u64::from_le_bytes([byte; 8])
    }
    // The high bit of each byte of a sum tells whether that byte of `ascii` is
    // at least the one that was taken from 128. No sum is more than 255, so a
    // byte never changes the one after it.
    let ascii = bytes & each(0x7f);
    let lower = ascii | each(0x20);
    let letter = (lower + each(128 - b'a')) & !(lower + each(127 - b'z'));
    let digit = (ascii + each(128 - b'0')) & !(ascii + each(127 - b'9'));
    let underscore = each(128) - (ascii ^ each(b'_'));
    let others = !(letter | digit | underscore) | bytes;
    ((others & each(128)).trailing_zeros() / u8::BITS) as usize
}

/// The names that were read last, so that one that comes again shares its
/// memory with the one before. The place of a name depends on its first bytes
/// and its length: names that want the same place cost no more than they would
/// without this.
struct Names {
    /// One more than the index of the name for each place, and 0 for a free one.
    places: [u8; Names::PLACES],
    /// Those that a small request has, which needs no other memory for them.
    first: [Option<(Start, Name)>; Names::FIRST],
    /// Those after `first`.
    more: Vec<(Start, Name)>,
    /// How many there are in both.
    count: u8,
}

impl Default for Names {
    fn default() -> Self {
        Self {
            places: [0; Self::PLACES],
            first: [const { None }; Self::FIRST],
            more: Vec::new(),
            count: 0,
        }
    }
}

impl Names {
    /// Few enough for an index to be a byte.
    const PLACES: usize = 128;
    const FIRST: usize = 6;

    #[inline]
    fn get<'a>(&mut self, start: Start, text: impl Fn() -> &'a str) -> Name {
        let hash = (start.bytes ^ start.len as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let place = (hash >> (u64::BITS - Self::PLACES.ilog2())) as usize;
        let index = usize::from(self.places[place % Self::PLACES]).wrapping_sub(1);
        let known = match self.first.get(index) {
            Some(known) => known.as_ref(),
            None => self.more.get(index.wrapping_sub(Self::FIRST)),
        };
        if let Some((known, name)) = known
            && *known == start
            && (start.len <= 8 || name == text())
        {
            return name.clone();
        }
        self.add(place, index, start, Name::new(text()))
    }

    #[inline(never)]
    fn add(&mut self, place: usize, index: usize, start: Start, name: Name) -> Name {
        // A name that wants the place of another one takes it.
        let index = match index {
            usize::MAX => {
                self.count += 1;
                self.places[place % Self::PLACES] = self.count;
                usize::from(self.count) - 1
            }
            index => index,
        };
        let known = (start, name.clone());
        if let Some(first) = self.first.get_mut(index) {
            *first = Some(known);
        } else if let Some(more) = self.more.get_mut(index - Self::FIRST) {
            *more = known;
        } else {
            if self.more.is_empty() {
                self.more.reserve(16);
            }
            self.more.push(known);
        }
        name
    }
}

impl<'a> Cursor<'a> {
    pub(super) fn new(input: &'a str, budget: ItemBudget) -> Self {
        let mut cursor = Self {
            input,
            at: 0,
            line: 1,
            line_start: 0,
            names: Names::default(),
            budget,
            lists: Lists::default(),
        };
        cursor.skip_ignored();
        cursor
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.input.as_bytes().get(at).copied()
    }

    /// How much of the text was read, and how much is left.
    #[inline]
    pub(super) const fn progress(&self) -> (usize, usize) {
        (self.at, self.input.len().saturating_sub(self.at))
    }

    /// The first byte of the next token.
    pub(super) fn peek(&self) -> Option<u8> {
        self.byte(self.at)
    }

    /// The position of the next token.
    pub(super) fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: u32::try_from(self.at - self.line_start + 1).unwrap_or(u32::MAX),
        }
    }

    /// Goes over the bytes of a class that are next. All of the class have to be
    /// one column wide.
    fn skip(&mut self, class: u8) {
        let bytes = self.input.as_bytes().get(self.at..).unwrap_or_default();
        self.at += bytes
            .iter()
            .position(|&byte| !is(byte, class))
            .unwrap_or(bytes.len());
    }

    /// Goes one byte on in something that may have line ends and characters of
    /// more than one byte.
    fn advance(&mut self, byte: u8) {
        self.at += 1;
        match byte {
            b'\n' => {
                self.line = self.line.saturating_add(1);
                self.line_start = self.at;
            }
            // The line feed after it ends the same line, and counts it.
            b'\r' if self.peek() != Some(b'\n') => {
                self.line = self.line.saturating_add(1);
                self.line_start = self.at;
            }
            byte if is_continuation(byte) => self.line_start += 1,
            _ => {}
        }
    }

    /// Skips white space, line ends, commas, comments and byte order marks.
    #[inline(always)]
    fn skip_ignored(&mut self) {
        // Most tokens have nothing or one space after them.
        if self.peek() == Some(b' ') {
            self.at += 1;
        }
        if self.peek().is_some_and(|byte| is(byte, class::IGNORED)) {
            self.skip_more_ignored();
        }
    }

    #[inline(never)]
    fn skip_more_ignored(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b',' | b'\t' => self.skip(class::BLANK),
                b'\n' | b'\r' => self.advance(byte),
                b'#' => {
                    while let Some(byte) = self.peek()
                        && !matches!(byte, b'\n' | b'\r')
                    {
                        self.advance(byte);
                        self.skip(class::PLAIN);
                    }
                }
                0xEF if self.rest().starts_with("\u{feff}") => {
                    self.at += 3;
                    self.line_start += 2;
                }
                _ => return,
            }
        }
    }

    /// What is not read yet. Empty rather than a panic if the cursor were
    /// inside of a character.
    fn rest(&self) -> &'a str {
        self.input.get(self.at..).unwrap_or_default()
    }

    /// Reads `byte` if it is next.
    pub(super) fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
            self.skip_ignored();
        }
        found
    }

    pub(super) fn expect(&mut self, byte: u8) -> Result<()> {
        match self.eat(byte) {
            true => Ok(()),
            false => Err(self.unexpected(Expected::Punctuator(byte.into()))),
        }
    }

    /// Reads a `...`.
    pub(super) fn ellipsis(&mut self) -> Result<()> {
        if !self.rest().starts_with("...") {
            return Err(self.unexpected(Expected::Selection));
        }
        self.at += 3;
        self.skip_ignored();
        Ok(())
    }

    pub(super) fn at_name(&self) -> bool {
        self.peek().is_some_and(|byte| is(byte, class::NAME_START))
    }

    /// The start of the next token if it is a name, and an empty one otherwise.
    #[inline]
    fn next_name(&self) -> Start {
        if !self.at_name() {
            return Start { bytes: 0, len: 0 };
        }
        let bytes = self.eight_bytes(self.at);
        match name_bytes(bytes) {
            len @ 0..8 => Start {
                bytes: bytes & !(u64::MAX << (len * 8)),
                len,
            },
            _ => Start {
                bytes,
                len: self.long_name(),
            },
        }
    }

    /// The length of the name that is next, which has eight bytes or more.
    #[inline(never)]
    fn long_name(&self) -> usize {
        let mut len = 8;
        loop {
            let more = name_bytes(self.eight_bytes(self.at + len));
            len += more;
            if more < 8 {
                return len;
            }
        }
    }

    /// The bytes from `at` on, the first one lowest, and zeros after the end.
    #[inline]
    fn eight_bytes(&self, at: usize) -> u64 {
        let rest = self.input.as_bytes().get(at..).unwrap_or_default();
        match rest.first_chunk() {
            Some(bytes) => u64::from_le_bytes(*bytes),
            None => rest
                .iter()
                .rev()
                .fold(0, |bytes, &byte| bytes << 8 | u64::from(byte)),
        }
    }

    /// The next token if it is a name, and nothing otherwise.
    pub(super) fn peek_word(&self) -> &'a str {
        let end = self.at + self.next_name().len;
        self.input.get(self.at..end).unwrap_or_default()
    }

    /// Reads a name.
    pub(super) fn word(&mut self) -> Result<Word<'a>> {
        let start = self.next_name();
        if start.len == 0 {
            return Err(self.unexpected(Expected::Name));
        }
        let from = self.at;
        self.at += start.len;
        let text = self.input.get(from..self.at).unwrap_or_default();
        self.skip_ignored();
        Ok(Word { text, start })
    }

    pub(super) fn name(&mut self) -> Result<Positioned<Name>> {
        let pos = self.pos();
        let start = self.next_name();
        if start.len == 0 {
            return Err(self.unexpected(Expected::Name));
        }
        let from = self.at;
        let input = self.input;
        self.at += start.len;
        let text = || input.get(from..from + start.len).unwrap_or_default();
        let name = self.names.get(start, text);
        self.skip_ignored();
        Ok(Positioned::new(name, pos))
    }

    /// What [`Cursor::word`] read, as a name.
    pub(super) fn known(&mut self, word: Word<'_>) -> Name {
        self.names.get(word.start, || word.text)
    }

    /// Reads `keyword` if it is next.
    pub(super) fn eat_keyword(&mut self, keyword: &str) -> bool {
        let found = self.peek_word() == keyword;
        if found {
            self.at += keyword.len();
            self.skip_ignored();
        }
        found
    }

    pub(super) fn expect_keyword(&mut self, keyword: &'static str) -> Result<()> {
        match self.eat_keyword(keyword) {
            true => Ok(()),
            false => Err(self.unexpected(Expected::Keyword(keyword))),
        }
    }

    /// Goes over the digits that are next, and returns how many there are.
    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    pub(super) fn number(&mut self) -> Result<Number> {
        let start = self.at;
        let pos = self.pos();
        let error = |kind| Err(syntax_error(kind, pos));

        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        self.digits();
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return error(SyntaxError::InvalidNumber);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits();
        }
        if self.at_name() || self.peek() == Some(b'.') {
            return error(SyntaxError::InvalidNumber);
        }
        // Reading it also finds missing digits and a zero before others.
        match self.input.get(start..self.at).unwrap_or_default().parse() {
            Ok(number) => {
                self.skip_ignored();
                Ok(number)
            }
            Err(ParseNumberError::OutOfRange) => error(SyntaxError::NumberOutOfRange),
            Err(_) => error(SyntaxError::InvalidNumber),
        }
    }

    /// Reads a string of either kind.
    pub(super) fn string(&mut self) -> Result<String> {
        let value = match self.rest().starts_with("\"\"\"") {
            true => self.block_string()?,
            false => self.simple_string()?,
        };
        self.skip_ignored();
        Ok(value)
    }

    fn simple_string(&mut self) -> Result<String> {
        let start = self.pos();
        self.at += 1;
        let mut value = String::new();
        let mut copied = self.at;
        loop {
            match self.peek() {
                Some(b'"') => {
                    value.push_str(self.input.get(copied..self.at).unwrap_or_default());
                    self.at += 1;
                    return Ok(value);
                }
                Some(b'\\') => {
                    value.push_str(self.input.get(copied..self.at).unwrap_or_default());
                    let Some((escaped, len)) = self.escape() else {
                        return Err(syntax_error(SyntaxError::InvalidEscape, self.pos()));
                    };
                    value.push(escaped);
                    self.at += len;
                    copied = self.at;
                }
                None | Some(b'\n' | b'\r') => {
                    return Err(syntax_error(SyntaxError::UnterminatedString, start));
                }
                Some(byte) => {
                    self.advance(byte);
                    self.skip(class::PLAIN);
                }
            }
        }
    }

    /// The character that the escape that is next stands for, and the length of
    /// the escape.
    fn escape(&self) -> Option<(char, usize)> {
        let escaped = match self.byte(self.at + 1)? {
            byte @ (b'"' | b'\\' | b'/') => char::from(byte),
            b'b' => '\x08',
            b'f' => '\x0C',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.unicode_escape(),
            _ => return None,
        };
        Some((escaped, 2))
    }

    /// The same for `\u0041`, for `\u{1F600}`, and for the two halves of a
    /// character in `\uD83D\uDE00`.
    fn unicode_escape(&self) -> Option<(char, usize)> {
        let digit = |at: usize| char::from(self.byte(self.at + at)?).to_digit(16);
        let four =
            |from: usize| (from..from + 4).try_fold(0, |code, at| Some(code << 4 | digit(at)?));
        if self.byte(self.at + 2)? == b'{' {
            let mut code: u32 = digit(3)?;
            let mut at = 4;
            while self.byte(self.at + at)? != b'}' {
                code = code.checked_mul(16)? | digit(at)?;
                at += 1;
            }
            return Some((char::from_u32(code)?, at + 1));
        }
        let first = four(2)?;
        if let Some(value) = char::from_u32(first) {
            return Some((value, 6));
        }
        if self.byte(self.at + 6)? != b'\\' || self.byte(self.at + 7)? != b'u' {
            return None;
        }
        let halves = [u16::try_from(first).ok()?, u16::try_from(four(8)?).ok()?];
        let value = char::decode_utf16(halves).next()?.ok()?;
        Some((value, 12))
    }

    fn block_string(&mut self) -> Result<String> {
        let start = self.pos();
        self.at += 3;
        let from = self.at;
        let mut has_escape = false;
        loop {
            match self.peek() {
                Some(b'"') if self.rest().starts_with("\"\"\"") => {
                    let raw = self.input.get(from..self.at).unwrap_or_default();
                    self.at += 3;
                    let value = block_string_value(raw);
                    return Ok(match has_escape {
                        true => value.replace("\\\"\"\"", "\"\"\""),
                        false => value,
                    });
                }
                Some(b'\\') if self.rest().starts_with("\\\"\"\"") => {
                    has_escape = true;
                    self.at += 4;
                }
                Some(byte) => {
                    self.advance(byte);
                    self.skip(class::PLAIN);
                }
                None => {
                    return Err(syntax_error(SyntaxError::UnterminatedBlockString, start));
                }
            }
        }
    }

    /// The error that something else than the next token has to be there.
    #[cold]
    pub(super) fn unexpected(&self, expected: Expected) -> Error {
        let found = self.rest().chars().next();
        Error::Syntax {
            kind: SyntaxError::Unexpected { expected, found },
            pos: self.pos(),
        }
    }

    /// The error that the next token is a name with another meaning.
    #[cold]
    pub(super) fn reserved_name(&self) -> Error {
        Error::Syntax {
            kind: SyntaxError::ReservedName,
            pos: self.pos(),
        }
    }

    /// Counts an item that begins with the next token. This comes before it is read, so
    /// nothing is allocated for one that is too many.
    #[inline]
    pub(super) fn count_item(&mut self) -> Result<Counted> {
        match self.budget.take() {
            Some(counted) => Ok(counted),
            None => Err(self.too_many()),
        }
    }

    #[cold]
    fn too_many(&self) -> Error {
        Error::TooManyItems { pos: self.pos() }
    }

    /// The error that the next token is nested too deep.
    #[cold]
    pub(super) fn too_deep(&self) -> Error {
        Error::RecursionLimitExceeded { pos: self.pos() }
    }

    /// The error that the next selection set is nested too deep.
    #[cold]
    pub(super) fn too_many_nested(&self) -> Error {
        Error::TooManyNestedSelections { pos: self.pos() }
    }
}

/// The value of a block string: without the indent that all lines but the first
/// have in common, and without blank lines at its begin and end.
fn block_string_value(raw: &str) -> String {
    let indent = |line: &str| line.bytes().position(|byte| !matches!(byte, b'\t' | b' '));

    let has_content = |line: &str| indent(line).is_some();

    if !raw.bytes().any(|byte| matches!(byte, b'\n' | b'\r')) {
        return match has_content(raw) {
            true => raw.to_owned(),
            false => String::new(),
        };
    }

    let common_indent = lines(raw).skip(1).filter_map(indent).min().unwrap_or(0);
    let mut value = String::with_capacity(raw.len());
    // The length up to the last line with something in it, once there is one.
    let mut end = None;
    for (at, line) in lines(raw).enumerate() {
        let has_content = has_content(line);
        if end.is_none() && !has_content {
            continue;
        }
        if end.is_some() {
            value.push('\n');
        }
        let indent = if at == 0 { 0 } else { common_indent };
        // A line that is shorter than the indent is blank.
        value.push_str(line.get(indent..).unwrap_or_default());
        if has_content {
            end = Some(value.len());
        }
    }
    value.truncate(end.unwrap_or(0));
    value
}

/// The lines of a text, each without its end, which is `\n`, `\r` or `\r\n`.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    iter::from_fn(move || {
        let text = rest?;
        let Some(end) = text.bytes().position(|byte| matches!(byte, b'\n' | b'\r')) else {
            return rest.take();
        };
        let (line, after) = text.split_at(end);
        rest = after.strip_prefix("\r\n").or_else(|| after.get(1..));
        Some(line)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_ends_at_the_first_other_byte() {
        for byte in 0..=u8::MAX {
            let is_name = byte.is_ascii_alphanumeric() || byte == b'_';
            for at in 0..8 {
                // The bytes after it do not count, whatever they are.
                for after in [0, b'a', byte, 0xFF] {
                    let mut bytes = [b'z'; 8];
                    bytes[at] = byte;
                    bytes[at + 1..].fill(after);
                    let after_is_name = after == b'a' || is_name && after == byte;
                    let expected = match (is_name, after_is_name) {
                        (false, _) => at,
                        (true, false) => at + 1,
                        (true, true) => 8,
                    };
                    assert_eq!(name_bytes(u64::from_le_bytes(bytes)), expected, "{bytes:?}");
                }
            }
        }
    }

    #[test]
    fn a_name_is_the_one_in_the_text() {
        // Many more than there are places, of every length around eight bytes,
        // and some that differ only after them.
        let names: Vec<_> = (0..500)
            .map(|at| format!("{}{at}", &"abcdefghijklmnopq"[..at % 17 + 1]))
            .collect();
        let text = names.join(" ");
        for _ in 0..2 {
            let mut cursor = Cursor::new(&text, ItemBudget::unlimited());
            for name in &names {
                assert_eq!(cursor.name().unwrap().node, **name);
            }
            assert_eq!(cursor.peek(), None);
        }
    }

    #[test]
    fn many_names_that_come_again_share_their_memory() {
        // More than there is room for without other memory.
        let text = "one two three four five six seven eight nine ten ".repeat(2);
        let mut cursor = Cursor::new(&text, ItemBudget::unlimited());
        let names = [(); 20].map(|()| cursor.name().unwrap().node);
        for at in 0..10 {
            let (first, again) = (names[at].as_str(), names[at + 10].as_str());
            assert!(std::ptr::eq(first, again), "{first}");
        }
    }

    #[test]
    fn a_name_that_comes_again_shares_its_memory() {
        let mut cursor = Cursor::new("id createdAt id createdAt", ItemBudget::unlimited());
        let names = [(); 4].map(|()| cursor.name().unwrap().node);
        assert!(std::ptr::eq(names[0].as_str(), names[2].as_str()));
        assert!(std::ptr::eq(names[1].as_str(), names[3].as_str()));
    }
}
