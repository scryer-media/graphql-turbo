//! Reads tokens.

use graphql_turbo_value::{Name, Number, ParseNumberError};

use crate::{
    Error, Expected, Result, SyntaxError,
    pos::{Pos, Positioned},
};

/// What a byte can be. A byte is in as many classes as it has bits.
mod class {
    /// Begins a name.
    pub(super) const NAME_START: u8 = 1;
    /// Is in a name.
    pub(super) const NAME: u8 = 2;
    /// Is ignored between tokens, and one column wide.
    pub(super) const BLANK: u8 = 4;
    /// Is one column wide in a string or comment, and does not end it.
    pub(super) const PLAIN: u8 = 8;

    pub(super) static OF: [u8; 256] = {
        let mut of = [0; 256];
        let mut byte = 0;
        while byte < 128 {
            let char = byte as u8;
            if char.is_ascii_alphabetic() || char == b'_' {
                of[byte] |= NAME_START | NAME;
            }
            if char.is_ascii_digit() {
                of[byte] |= NAME;
            }
            if matches!(char, b' ' | b',' | b'\t') {
                of[byte] |= BLANK;
            }
            if !matches!(char, b'"' | b'\\' | b'\n' | b'\r') {
                of[byte] |= PLAIN;
            }
            byte += 1;
        }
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
    /// The line that the next token is in. A carriage return begins a line
    /// without counting it, so that one with a line feed counts once.
    line: usize,
    /// The offset that column 1 of the line would have if all of its
    /// characters up to the next token were one byte long.
    line_start: usize,
}

impl<'a> Cursor<'a> {
    pub(super) fn new(input: &'a str) -> Self {
        let mut cursor = Self {
            input,
            at: 0,
            line: 1,
            line_start: 0,
        };
        cursor.skip_ignored();
        cursor
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.input.as_bytes().get(at).copied()
    }

    /// The first byte of the next token.
    pub(super) fn peek(&self) -> Option<u8> {
        self.byte(self.at)
    }

    /// The position of the next token.
    pub(super) fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.at - self.line_start + 1,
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
                self.line += 1;
                self.line_start = self.at;
            }
            b'\r' => self.line_start = self.at,
            byte if is_continuation(byte) => self.line_start += 1,
            _ => {}
        }
    }

    /// Skips white space, line ends, commas, comments and byte order marks.
    fn skip_ignored(&mut self) {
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

    /// The next token if it is a name, and nothing otherwise.
    pub(super) fn peek_word(&self) -> &'a str {
        if !self.at_name() {
            return "";
        }
        let bytes = self.input.as_bytes().get(self.at..).unwrap_or_default();
        let len = bytes.iter().position(|&byte| !is(byte, class::NAME));
        self.input
            .get(self.at..self.at + len.unwrap_or(bytes.len()))
            .unwrap_or_default()
    }

    /// Reads a name.
    pub(super) fn word(&mut self) -> Result<&'a str> {
        let word = self.peek_word();
        if word.is_empty() {
            return Err(self.unexpected(Expected::Name));
        }
        self.at += word.len();
        self.skip_ignored();
        Ok(word)
    }

    pub(super) fn name(&mut self) -> Result<Positioned<Name>> {
        let pos = self.pos();
        Ok(Positioned::new(Name::new(self.word()?), pos))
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
            b'u' => {
                let mut code = 0;
                for at in 2..6 {
                    code = code * 16 + char::from(self.byte(self.at + at)?).to_digit(16)?;
                }
                return Some((char::from_u32(code)?, 6));
            }
            _ => return None,
        };
        Some((escaped, 2))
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

    /// The error that the next token is nested too deep.
    #[cold]
    pub(super) fn too_deep(&self) -> Error {
        Error::RecursionLimitExceeded { pos: self.pos() }
    }
}

/// The value of a block string: without the indent that all lines but the first
/// have in common, and without blank lines at its begin and end.
fn block_string_value(raw: &str) -> String {
    let indent = |line: &str| line.bytes().position(|byte| !matches!(byte, b'\t' | b' '));

    let lines: Vec<_> = raw
        .split("\r\n")
        .flat_map(|lines| lines.split(['\r', '\n']))
        .collect();
    let common_indent = lines
        .iter()
        .skip(1)
        .filter_map(|line| indent(line))
        .min()
        .unwrap_or(0);

    let has_content = |line: &&str| indent(line).is_some();
    let first = lines.iter().position(has_content).unwrap_or(lines.len());
    let end = lines.iter().rposition(has_content).map_or(0, |at| at + 1);

    let mut value = String::with_capacity(raw.len());
    for (at, line) in lines.iter().enumerate().take(end).skip(first) {
        if at > first {
            value.push('\n');
        }
        let indent = if at == 0 { 0 } else { common_indent };
        // A line that is shorter than the indent is blank.
        value.push_str(line.get(indent..).unwrap_or_default());
    }
    value
}
