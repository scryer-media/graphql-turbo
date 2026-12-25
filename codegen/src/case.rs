// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The cases that the names of a schema are converted to.
//!
//! A word ends where a character is not alphanumeric, where an upper case
//! letter comes after a lower case one, and before the last one of several
//! upper case letters if a lower case one comes after it: `XMLHttpRequest` is
//! `XML`, `Http` and `Request`. Digits belong to the word before them.

fn words(name: &str) -> Vec<&str> {
    #[derive(Clone, Copy, PartialEq)]
    enum Last {
        None,
        Lower,
        Upper,
    }

    let mut words = Vec::new();
    for part in name.split(|c: char| !c.is_alphanumeric()) {
        let mut start = 0;
        let mut last = Last::None;
        let mut chars = part.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let Some(&(next_at, next)) = chars.peek() else {
                words.extend(part.get(start..));
                break;
            };
            let this = if c.is_lowercase() {
                Last::Lower
            } else if c.is_uppercase() {
                Last::Upper
            } else {
                last
            };
            let end = if this == Last::Lower && next.is_uppercase() {
                next_at
            } else if last == Last::Upper && c.is_uppercase() && next.is_lowercase() {
                at
            } else {
                last = this;
                continue;
            };
            words.extend(part.get(start..end));
            start = end;
            last = Last::None;
        }
    }
    words
}

/// The first letter in upper case and the others in lower case.
fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        let mut out: String = first.to_uppercase().collect();
        out.push_str(&lower(chars.as_str()));
        out
    })
}

fn lower(word: &str) -> String {
    // Only a sigma at the end of a word is written in its final form.
    match word.strip_suffix('Σ') {
        Some(word) => word
            .chars()
            .flat_map(char::to_lowercase)
            .chain(['ς'])
            .collect(),
        None => word.chars().flat_map(char::to_lowercase).collect(),
    }
}

/// `camelCase`
pub fn camel(name: &str) -> String {
    // As nearly every field is written in Rust.
    let is_snake = |byte: u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_');
    if name.bytes().all(is_snake) {
        let mut out = String::with_capacity(name.len());
        for word in name.split('_').filter(|word| !word.is_empty()) {
            let is_first = out.is_empty();
            out.push_str(word);
            let first = out.len() - word.len();
            if let Some(first) = out.get_mut(first..=first).filter(|_| !is_first) {
                first.make_ascii_uppercase();
            }
        }
        return out;
    }
    let words = words(name);
    let mut words = words.into_iter();
    let mut out = words.next().map(lower).unwrap_or_default();
    out.extend(words.map(capitalized));
    out
}

/// `PascalCase`
pub fn pascal(name: &str) -> String {
    words(name).into_iter().map(capitalized).collect()
}

/// `snake_case`
pub fn snake(name: &str) -> String {
    let words: Vec<_> = words(name).into_iter().map(lower).collect();
    words.join("_")
}

/// `SCREAMING_SNAKE_CASE`
pub fn screaming_snake(name: &str) -> String {
    words(name).join("_").to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_split_into_words() {
        for (name, camel_, pascal_, snake_, screaming) in [
            (
                "user_name",
                "userName",
                "UserName",
                "user_name",
                "USER_NAME",
            ),
            ("UserName", "userName", "UserName", "user_name", "USER_NAME"),
            (
                "XMLHttpRequest",
                "xmlHttpRequest",
                "XmlHttpRequest",
                "xml_http_request",
                "XML_HTTP_REQUEST",
            ),
            (
                "FIELD_NAME11",
                "fieldName11",
                "FieldName11",
                "field_name11",
                "FIELD_NAME11",
            ),
            ("a1b2_c3D", "a1b2C3D", "A1b2C3D", "a1b2_c3_d", "A1B2_C3_D"),
            ("aB1cD", "aB1cD", "AB1cD", "a_b1c_d", "A_B1C_D"),
            (
                "ABC123DEF456",
                "abc123def456",
                "Abc123def456",
                "abc123def456",
                "ABC123DEF456",
            ),
            ("__leading_", "leading", "Leading", "leading", "LEADING"),
            ("r#type", "rType", "RType", "r_type", "R_TYPE"),
            ("ID", "id", "Id", "id", "ID"),
            ("x", "x", "X", "x", "X"),
            ("_", "", "", "", ""),
            (
                "99_problems",
                "99Problems",
                "99Problems",
                "99_problems",
                "99_PROBLEMS",
            ),
            (
                "fiancéeName",
                "fiancéeName",
                "FiancéeName",
                "fiancée_name",
                "FIANCÉE_NAME",
            ),
            ("ßeta", "ßeta", "SSeta", "ßeta", "SSETA"),
            (
                "ΦΙΛΟΣ ΦΙΛΟΣ",
                "φιλοςΦιλος",
                "ΦιλοςΦιλος",
                "φιλος_φιλος",
                "ΦΙΛΟΣ_ΦΙΛΟΣ",
            ),
        ] {
            assert_eq!(camel(name), camel_, "{name}");
            assert_eq!(pascal(name), pascal_, "{name}");
            assert_eq!(snake(name), snake_, "{name}");
            assert_eq!(screaming_snake(name), screaming, "{name}");
        }
    }
}
