//! Bounds how deep a document nests before the grammar reads it.
//!
//! The code made from the grammar calls itself for everything inside brackets,
//! so without a bound a short text with many of them would use up the stack.

use super::MAX_RECURSION_DEPTH;
use crate::{Error, Result};

/// The most brackets that are open at once in a document within
/// [`MAX_RECURSION_DEPTH`]: those of an operation's selection set and all that
/// it nests, of the arguments of a field, and of all that a value nests.
const MAX_NESTING: usize = 1 + MAX_RECURSION_DEPTH + 1 + MAX_RECURSION_DEPTH;

/// Checks that no more than [`MAX_NESTING`] brackets are open at once.
///
/// It stops early where the grammar would not read on.
pub(super) fn check_nesting(input: &str) -> Result<()> {
    let mut rest = input.as_bytes();
    let mut depth = 0_usize;
    while let Some((byte, after)) = rest.split_first() {
        rest = match byte {
            b'{' | b'[' | b'(' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Err(Error::RecursionLimitExceeded);
                }
                after
            }
            b'}' | b']' | b')' => {
                depth = depth.saturating_sub(1);
                after
            }
            b'#' => {
                let end = after.iter().position(|byte| matches!(byte, b'\n' | b'\r'));
                end.map_or(&[], |end| &after[end..])
            }
            b'"' => match after_string(after) {
                Some(after) => after,
                None => return Ok(()),
            },
            // Only strings have these.
            b'\\' => return Ok(()),
            _ => after,
        };
    }
    Ok(())
}

/// What comes after a string whose first quote is gone already.
fn after_string(text: &[u8]) -> Option<&[u8]> {
    if let Some(after) = text.strip_prefix(b"\"") {
        // A block string without an end is an empty string to the grammar, and
        // another one that begins there.
        let block = after.strip_prefix(b"\"").and_then(after_block_string);
        return Some(block.unwrap_or(after));
    }
    let mut rest = text;
    loop {
        rest = match rest {
            [b'"', after @ ..] => return Some(after),
            [b'\\', _, after @ ..] => after,
            [b'\n' | b'\r', ..] | [] => return None,
            [_, after @ ..] => after,
        };
    }
}

/// What comes after the end of a block string.
fn after_block_string(mut rest: &[u8]) -> Option<&[u8]> {
    loop {
        rest = match rest {
            [b'\\', b'"', b'"', b'"', after @ ..] => after,
            [b'"', b'"', b'"', after @ ..] => return Some(after),
            [_, after @ ..] => after,
            [] => return None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_too_deep(input: &str) -> bool {
        check_nesting(input) == Err(Error::RecursionLimitExceeded)
    }

    #[test]
    fn counts_open_brackets_only() {
        assert!(!is_too_deep(&"{".repeat(MAX_NESTING)));
        assert!(is_too_deep(&"{".repeat(MAX_NESTING + 1)));
        assert!(is_too_deep(&"[{(".repeat(MAX_NESTING)));
        assert!(!is_too_deep(&"[{()}]".repeat(MAX_NESTING)));
    }

    #[test]
    fn brackets_in_text_do_not_count() {
        let deep = "[".repeat(MAX_NESTING + 1);
        for text in [
            format!("# {deep}"),
            format!("\"{deep}\""),
            format!(r#""\"{deep}""#),
            format!("\"\"\"\n{deep}\"\"\""),
            format!(r#""""\"""{deep}""""#),
        ] {
            assert!(!is_too_deep(&text), "{text}");
        }
    }

    #[test]
    fn brackets_after_text_count() {
        let deep = "[".repeat(MAX_NESTING + 1);
        for before in [
            "# a\n",
            "# \"\r",
            "\"\"",
            r#""\\""#,
            r#""\"""#,
            "\"\"\"\"\"\"",
            r#""""\"""""""#,
            // Two empty strings, for the grammar.
            "\"\"\"\"",
        ] {
            assert!(is_too_deep(&format!("{before}{deep}")), "{before}");
        }
    }
}
