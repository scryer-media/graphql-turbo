// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Whether a text is JSON, and if not, what is wrong with it and where.
//!
//! This goes through the text a byte at a time, which is slower than what the
//! the JSON library does. It is for text that the library refused, and for JSON
//! that is kept as text.

use super::{Error, ErrorKind, MAX_DEPTH, Result};
use crate::escape;

/// Checks that a text is one JSON value that can be read.
pub(crate) fn check(json: &[u8]) -> Result<()> {
    super::check_len(json.len())?;
    // What is not UTF-8 is not JSON, wherever it is.
    let (text, bad) = match std::str::from_utf8(json) {
        Ok(_) => (json, None),
        Err(err) => (
            json.split_at(err.valid_up_to()).0,
            Some(match err.error_len() {
                Some(_) => ErrorKind::Syntax,
                None => ErrorKind::UnexpectedEnd,
            }),
        ),
    };
    let mut scanner = Scanner {
        text,
        at: 0,
        in_string: false,
    };
    let kind = match (scanner.document(), bad) {
        (Ok(()), None) => return Ok(()),
        (Ok(()) | Err(ErrorKind::UnexpectedEnd), Some(bad)) => {
            scanner.at = text.len();
            // Only a string can go on with a character that is cut off.
            if scanner.in_string {
                bad
            } else {
                ErrorKind::Syntax
            }
        }
        (Err(kind), _) => kind,
    };
    let at = match kind {
        ErrorKind::UnexpectedEnd => json.len(),
        _ => scanner.at,
    };
    Err(Error::at(kind, json, at))
}

/// Whether the lists and objects of a text go deeper than [`MAX_DEPTH`], for a text that is
/// JSON. For any other text it is so if a library could go deeper into it.
pub(super) fn is_too_deep(json: &[u8]) -> bool {
    let mut depth = 0_usize;
    let mut rest = json;
    loop {
        // Most of a text is neither a bracket nor a quote: eight bytes at once have none.
        while let Some((eight, after)) = rest.split_first_chunk::<8>() {
            if may_have_mark(u64::from_le_bytes(*eight)) {
                break;
            }
            rest = after;
        }
        let Some((byte, after)) = rest.split_first() else {
            return false;
        };
        rest = after;
        // `[` and `{` differ in one bit, and so do `]` and `}`. No other byte is one of them
        // with that bit.
        if *byte == b'"' {
            rest = after_string(rest);
        } else if *byte | 0x20 == b'{' {
            depth += 1;
            if depth > MAX_DEPTH {
                return true;
            }
        } else if *byte | 0x20 == b'}' {
            depth = depth.saturating_sub(1);
        }
    }
}

/// Whether one of eight bytes is a bracket or a quote. It may say so of eight that have
/// none, and never the other way round.
#[inline]
const fn may_have_mark(eight: u64) -> bool {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    const TOPS: u64 = u64::from_ne_bytes([0x80; 8]);
    // Which bytes are zero. A byte above one that is may be marked as well.
    const fn zeros(of: u64) -> u64 {
        of.wrapping_sub(ONES) & !of & TOPS
    }
    let folded = eight | (ONES * 0x20);
    let open = zeros(folded ^ (ONES * b'{' as u64));
    let close = zeros(folded ^ (ONES * b'}' as u64));
    let quote = zeros(eight ^ (ONES * b'"' as u64));
    open | close | quote != 0
}

/// What comes after the string that these bytes are in.
pub(super) fn after_string(mut rest: &[u8]) -> &[u8] {
    while let Some((byte, after)) = rest.split_first() {
        rest = match byte {
            b'"' => return after,
            // Many of them may be next to each other.
            b'\\' => after.get(1..).unwrap_or_default(),
            _ => after.get(escape::skip(after).len..).unwrap_or_default(),
        };
    }
    rest
}

struct Scanner<'a> {
    text: &'a [u8],
    at: usize,
    /// Whether it stopped inside a string.
    in_string: bool,
}

type Scanned<T = ()> = std::result::Result<T, ErrorKind>;

impl Scanner<'_> {
    fn document(&mut self) -> Scanned {
        // The lists and objects around the current place, a bit for each: 1 for
        // an object. The last one is the lowest bit.
        const { assert!(MAX_DEPTH < u128::BITS as usize) }
        let (mut objects, mut depth) = (0_u128, 0_usize);
        loop {
            // Here a value has to start.
            self.skip_space();
            match self.peek()? {
                open @ (b'[' | b'{') => {
                    if depth == MAX_DEPTH {
                        return Err(ErrorKind::TooDeep);
                    }
                    self.at += 1;
                    depth += 1;
                    let object = open == b'{';
                    objects = objects << 1 | u128::from(object);
                    self.skip_space();
                    let close = if object { b'}' } else { b']' };
                    if self.peek()? != close {
                        if object {
                            self.name()?;
                        }
                        continue;
                    }
                }
                b'"' => self.string()?,
                b'-' | b'0'..=b'9' => self.number()?,
                b't' => self.word(b"true")?,
                b'f' => self.word(b"false")?,
                b'n' => self.word(b"null")?,
                _ => return Err(ErrorKind::Syntax),
            }
            // Here a value has ended, or a list or object is about to.
            loop {
                self.skip_space();
                if depth == 0 {
                    if self.at == self.text.len() {
                        return Ok(());
                    }
                    return Err(ErrorKind::Syntax);
                }
                let object = objects & 1 == 1;
                match self.peek()? {
                    b',' => {
                        self.at += 1;
                        if object {
                            self.skip_space();
                            self.name()?;
                        }
                        break;
                    }
                    b'}' if object => {}
                    b']' if !object => {}
                    _ => return Err(ErrorKind::Syntax),
                }
                self.at += 1;
                depth -= 1;
                objects >>= 1;
            }
        }
    }

    fn peek(&self) -> Scanned<u8> {
        self.text
            .get(self.at)
            .copied()
            .ok_or(ErrorKind::UnexpectedEnd)
    }

    fn skip_space(&mut self) {
        while let Ok(b' ' | b'\n' | b'\r' | b'\t') = self.peek() {
            self.at += 1;
        }
    }

    /// The name of a field and the colon after it.
    fn name(&mut self) -> Scanned {
        self.byte(|byte| byte == b'"')?;
        self.at -= 1;
        self.string()?;
        self.skip_space();
        self.byte(|byte| byte == b':')
    }

    fn byte(&mut self, expected: impl Fn(u8) -> bool) -> Scanned {
        if !expected(self.peek()?) {
            return Err(ErrorKind::Syntax);
        }
        self.at += 1;
        Ok(())
    }

    fn word(&mut self, word: &[u8]) -> Scanned {
        word.iter()
            .try_for_each(|letter| self.byte(|byte| byte == *letter))
    }

    fn digits(&mut self) -> Scanned {
        self.byte(|byte| byte.is_ascii_digit())?;
        while self.peek().is_ok_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Scanned {
        let start = self.at;
        if self.peek()? == b'-' {
            self.at += 1;
        }
        if self.peek()? == b'0' {
            self.at += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Ok(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if let Ok(b'e' | b'E') = self.peek() {
            self.at += 1;
            if let Ok(b'+' | b'-') = self.peek() {
                self.at += 1;
            }
            self.digits()?;
        }
        let finite = std::str::from_utf8(&self.text[start..self.at])
            .ok()
            .and_then(|text| text.parse::<f64>().ok())
            .is_some_and(f64::is_finite);
        if !finite {
            self.at = start;
            return Err(ErrorKind::NumberOutOfRange);
        }
        Ok(())
    }

    fn string(&mut self) -> Scanned {
        self.in_string = true;
        self.at += 1;
        loop {
            match self.peek()? {
                b'"' => break,
                b'\\' => {
                    self.at += 1;
                    self.escape()?;
                }
                0..=0x1f => return Err(ErrorKind::Syntax),
                _ => {
                    let rest = self.text.get(self.at..).unwrap_or_default();
                    self.at += escape::skip(rest).len;
                }
            }
        }
        self.at += 1;
        self.in_string = false;
        Ok(())
    }

    fn escape(&mut self) -> Scanned {
        if self.peek()? != b'u' {
            return self.byte(|byte| b"\"\\/bfnrt".contains(&byte));
        }
        match self.unit()? {
            // The first half of a character needs the other half.
            0xd800..=0xdbff => {
                self.byte(|byte| byte == b'\\')?;
                if self.peek()? != b'u' {
                    return Err(ErrorKind::Syntax);
                }
                let start = self.at;
                if !(0xdc00..=0xdfff).contains(&self.unit()?) {
                    self.at = start;
                    return Err(ErrorKind::Syntax);
                }
                Ok(())
            }
            0xdc00..=0xdfff => Err(ErrorKind::Syntax),
            _ => Ok(()),
        }
    }

    /// A `u` and four hex digits.
    fn unit(&mut self) -> Scanned<u32> {
        self.at += 1;
        let mut unit = 0;
        for _ in 0..4 {
            let digit = char::from(self.peek()?)
                .to_digit(16)
                .ok_or(ErrorKind::Syntax)?;
            unit = unit << 4 | digit;
            self.at += 1;
        }
        Ok(unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_as_deep_as_its_deepest_value() {
        for (levels, expected) in [
            (2, false),
            (MAX_DEPTH, false),
            (MAX_DEPTH + 1, true),
            (3 * MAX_DEPTH, true),
        ] {
            let (lists, ends) = ("[".repeat(levels - 1), "]".repeat(levels - 1));
            for text in [
                format!("[{lists}{ends}]"),
                format!("{{\"a\":{lists}{ends}}}"),
                // Many next to it are no deeper, and those in a string are none.
                format!("[{}{lists}{ends},[]]", "[],".repeat(200)),
                format!("[\"[[\\\"{}\",{lists}{ends}]", "{".repeat(200)),
            ] {
                assert_eq!(is_too_deep(text.as_bytes()), expected, "{levels}: {text}");
            }
        }
        assert!(!is_too_deep(b"1"));
    }

    /// The same as [`is_too_deep`], one byte at a time.
    fn is_too_deep_by_byte(json: &[u8]) -> bool {
        let mut depth = 0_usize;
        let mut rest = json;
        while let Some((byte, after)) = rest.split_first() {
            rest = after;
            match byte {
                b'"' => rest = after_string(rest),
                b'[' | b'{' => {
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return true;
                    }
                }
                b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        false
    }

    /// Eight bytes at once are passed over only if none of them counts: each byte that
    /// there is, alone and between others, and a bracket or a quote at each place of texts
    /// of every length up to 200.
    #[test]
    fn bytes_that_are_passed_over_do_not_count() {
        for byte in 0..=u8::MAX {
            let is_mark = matches!(byte, b'[' | b'{' | b']' | b'}' | b'"');
            for at in 0..8 {
                let mut eight = [b'7'; 8];
                eight[at] = byte;
                let found = may_have_mark(u64::from_le_bytes(eight));
                assert!(found || !is_mark, "{byte:#x} at {at}");
            }
            assert!(
                is_mark || byte | 0x20 == 0x22 || !may_have_mark(u64::from_le_bytes([byte; 8]))
            );
        }
        let opens = "[".repeat(MAX_DEPTH - 1);
        for len in 0..=200 {
            for mark in [b'[', b'{', b']', b'}', b'"'] {
                for at in 0..len {
                    let mut text = vec![b'1'; len];
                    text[at] = mark;
                    let text = [opens.as_bytes(), &text, b"[[]]"].concat();
                    assert_eq!(
                        is_too_deep(&text),
                        is_too_deep_by_byte(&text),
                        "{mark:#x} at {at} of {len}"
                    );
                }
            }
        }
    }
}
