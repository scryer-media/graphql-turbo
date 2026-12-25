// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Reads as much JSON as Cargo and `compile-bench` itself write.

#[derive(Debug, PartialEq)]
pub enum Json {
    /// `null`, `true` or `false`, which nothing here looks at.
    Word,
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries
                .iter()
                .find_map(|(key, value)| (key == name).then_some(value)),
            _ => None,
        }
    }

    /// The entries of an object, and none of anything else.
    pub fn entries(&self) -> &[(String, Json)] {
        match self {
            Json::Object(entries) => entries,
            _ => &[],
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            Json::Number(number) => Some(*number),
            _ => None,
        }
    }

    pub fn string(&self) -> Option<&str> {
        match self {
            Json::String(string) => Some(string),
            _ => None,
        }
    }

    pub fn array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// The value that `text` starts with. What follows it is not looked at.
pub fn parse(text: &str) -> Option<Json> {
    let mut rest = text;
    value(&mut rest)
}

fn value(rest: &mut &str) -> Option<Json> {
    skip_space(rest);
    match rest.chars().next()? {
        '"' => string(rest).map(Json::String),
        '[' => {
            let mut items = Vec::new();
            list(rest, ']', |rest| {
                items.push(value(rest)?);
                Some(())
            })?;
            Some(Json::Array(items))
        }
        '{' => {
            let mut entries = Vec::new();
            list(rest, '}', |rest| {
                skip_space(rest);
                let name = string(rest)?;
                skip_space(rest);
                *rest = rest.strip_prefix(':')?;
                entries.push((name, value(rest)?));
                Some(())
            })?;
            Some(Json::Object(entries))
        }
        _ => {
            let end = rest
                .find(|char: char| !(char.is_ascii_alphanumeric() || "+-.".contains(char)))
                .unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            *rest = after;
            match word {
                "null" | "true" | "false" => Some(Json::Word),
                number => number.parse().ok().map(Json::Number),
            }
        }
    }
}

fn list(rest: &mut &str, end: char, mut item: impl FnMut(&mut &str) -> Option<()>) -> Option<()> {
    *rest = rest.get(1..)?;
    skip_space(rest);
    if let Some(after) = rest.strip_prefix(end) {
        *rest = after;
        return Some(());
    }
    loop {
        item(rest)?;
        skip_space(rest);
        if let Some(after) = rest.strip_prefix(',') {
            *rest = after;
        } else {
            *rest = rest.strip_prefix(end)?;
            return Some(());
        }
    }
}

fn string(rest: &mut &str) -> Option<String> {
    let mut chars = rest.strip_prefix('"')?.chars();
    let mut string = String::new();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => string.push(match chars.next()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'u' => {
                    let digits = chars.as_str().get(..4)?;
                    chars = chars.as_str().get(4..)?.chars();
                    char::from_u32(u32::from_str_radix(digits, 16).ok()?)?
                }
                other => other,
            }),
            other => string.push(other),
        }
    }
    *rest = chars.as_str();
    Some(string)
}

fn skip_space(rest: &mut &str) {
    *rest = rest.trim_start();
}

/// A string as JSON.
pub fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for char in text.chars() {
        match char {
            '"' | '\\' => out.extend(['\\', char]),
            char if char < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(char))),
            char => out.push(char),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_values() {
        let json = parse(r#" { "a": [1, -2.5e1, []], "b": {}, "c": null, "d": "x" } ;"#).unwrap();
        assert_eq!(
            json.get("a"),
            Some(&Json::Array(vec![
                Json::Number(1.0),
                Json::Number(-25.0),
                Json::Array(vec![])
            ]))
        );
        assert_eq!(json.get("b"), Some(&Json::Object(vec![])));
        assert_eq!(json.get("c"), Some(&Json::Word));
        assert_eq!(json.get("d").and_then(Json::string), Some("x"));
        for broken in ["", "[1", "{\"a\" 1}", "\"open", "[1 2]", "nul"] {
            assert_eq!(parse(broken), None, "{broken}");
        }
    }

    #[test]
    fn a_quoted_string_is_read_back() {
        let text = "a \"b\" \\ \n é";
        assert_eq!(parse(&quote(text)), Some(Json::String(text.into())));
    }
}
