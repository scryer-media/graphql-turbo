// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many values the JSON of a request has.
//!
//! A value takes far more memory than its text: `[]` is two bytes of JSON, and a value
//! that has a place in a list and a size. So the length of a text says little about what
//! it takes to read it.

/// How many values the JSON of a request may have if nothing else is set.
pub(crate) const MAX_JSON_VALUES: usize = 1_000_000;

/// Whether a text of JSON has more than `max` values, those in lists and objects and the
/// lists and objects themselves.
///
/// For what is not JSON the answer means nothing, and reading it finds that out.
pub(crate) fn has_more_values(json: &[u8], max: usize) -> bool {
    // One byte for each, and one between two of them.
    if json.len() / 2 < max {
        return false;
    }
    // Then the bytes that one can come after, also those in strings. This looks at many
    // of them at once.
    let marks = json.iter().filter(|byte| {
        let is_open = **byte | 0x20 == b'{';
        is_open | (**byte == b',')
    });
    marks.count() >= max && count(json, max) > max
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
