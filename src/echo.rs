// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{self, Display, Formatter, Write};

/// How many characters of a name from a request a message has.
const MAX_NAME: usize = 64;
/// The same for the path to a value, which has several names.
const MAX_PATH: usize = 256;

/// Text of a request, fit to be a part of a message.
///
/// The client chose it, and the message goes to logs and back to the client. So
/// only the start of a long one is shown, and what could change how the rest of a
/// line reads is escaped.
pub(crate) struct Echo<'a> {
    text: &'a dyn Display,
    max: usize,
}

/// A name or a value of a request, for a message.
pub(crate) fn echo<T: Display>(text: &T) -> Echo<'_> {
    Echo {
        text,
        max: MAX_NAME,
    }
}

/// The path to a value of a request, for a message.
pub(crate) fn echo_path<T: Display>(text: &T) -> Echo<'_> {
    Echo {
        text,
        max: MAX_PATH,
    }
}

impl Display for Echo<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut start = Start {
            left: self.max,
            cut: false,
            out: f,
        };
        let written = write!(start, "{}", self.text);
        // Stopping there is how the rest is left out.
        if start.cut {
            return f.write_char('\u{2026}');
        }
        written
    }
}

struct Start<'a, 'f> {
    left: usize,
    cut: bool,
    out: &'a mut Formatter<'f>,
}

impl Write for Start<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for c in text.chars() {
            if self.left == 0 {
                self.cut = true;
                return Err(fmt::Error);
            }
            self.left -= 1;
            if changes_the_line(c) {
                write!(self.out, "{}", c.escape_unicode())?;
            } else {
                self.out.write_char(c)?;
            }
        }
        Ok(())
    }
}

/// Control characters, the ends of a line of Unicode, and what changes the
/// direction of the text.
fn changes_the_line(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    #[test]
    fn only_the_start_of_a_long_text_is_shown() {
        for (text, expected) in [
            (String::new(), String::new()),
            ("name".to_string(), "name".to_string()),
            ("\u{e9}".repeat(64), "\u{e9}".repeat(64)),
            ("\u{e9}".repeat(65), "\u{e9}".repeat(64) + "\u{2026}"),
            ("a".repeat(1 << 20), "a".repeat(64) + "\u{2026}"),
        ] {
            assert_eq!(echo(&text).to_string(), expected);
        }
        // It may come in several pieces.
        let list = Value::List(vec![Value::from(1); 1_000]);
        let shown = echo(&list).to_string();
        assert!(shown.starts_with("[1, 1"), "{shown}");
        assert_eq!(shown.chars().count(), 65);
        assert_eq!(echo_path(&"a".repeat(300)).to_string().chars().count(), 257);
    }

    #[test]
    fn what_changes_the_line_is_escaped() {
        for (text, expected) in [
            ("a\r\nb\u{1b}[31m", r"a\u{d}\u{a}b\u{1b}[31m"),
            ("a\0\u{85}", r"a\u{0}\u{85}"),
            ("a\u{202e}b\u{2028}\u{2066}", r"a\u{202e}b\u{2028}\u{2066}"),
            ("\"quoted\" \\ \u{1f600}", "\"quoted\" \\ \u{1f600}"),
        ] {
            assert_eq!(echo(&text).to_string(), expected);
        }
    }
}
