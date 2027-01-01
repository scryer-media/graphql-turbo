// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Whether a text is JSON, and if not, what is wrong with it and where.
//!
//! This goes through the text a byte at a time, which is slower than what the
//! JSON libraries do. It is for text that one of them refused, and for JSON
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

/// Whether more than [`MAX_DEPTH`] lists and objects are inside each other, for
/// a text that is JSON. For any other text the answer means nothing, but it is
/// `true` when a library would go that deep into it.
pub(super) fn is_too_deep(json: &[u8]) -> bool {
    let mut depth = 0_usize;
    let mut rest = json;
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        match byte {
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'"' => rest = after_string(rest),
            _ => {}
        }
    }
    false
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

/// Whether a `\u` has something else than four digits after it.
#[cfg(all(
    feature = "sonic-rs",
    not(target_arch = "x86"),
    any(target_pointer_width = "64", not(feature = "serde_json"))
))]
pub(super) fn has_bad_escape(json: &[u8]) -> bool {
    let mut rest = json;
    while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
        rest = rest.get(at + 1..).unwrap_or_default();
        let Some((escaped, after)) = rest.split_first() else {
            return false;
        };
        rest = after;
        if *escaped == b'u' {
            let digits = after.iter().take(4);
            if digits.filter(|byte| byte.is_ascii_hexdigit()).count() < 4 {
                return true;
            }
        }
    }
    false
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
