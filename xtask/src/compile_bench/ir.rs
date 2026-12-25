// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Says which code a file of LLVM IR is made of: its functions, grouped by the
//! item they are copies of.

use std::{
    collections::HashMap,
    io::{self, BufRead},
};

/// The functions made from one item of the source.
#[derive(Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub origin: Origin,
    pub lines: u64,
    pub copies: u64,
}

/// Where the item is, which is not where its copies are: those are all in the
/// consumer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Origin {
    /// What the macros made of it included.
    Consumer,
    Library,
    Elsewhere,
}

/// The groups of a file, the largest first. `consumer` is the crate it was made
/// from, and `library` what the names of this repository's crates start with.
pub fn groups(file: impl BufRead, consumer: &str, library: &str) -> io::Result<Vec<Group>> {
    let mut groups: HashMap<(String, u8), Group> = HashMap::new();
    let mut title = String::new();
    let mut current: Option<(String, Origin, u64)> = None;
    for line in file.lines() {
        let line = line?;
        if let Some((_, _, lines)) = &mut current {
            *lines += 1;
            if line == "}"
                && let Some((name, origin, lines)) = current.take()
            {
                let group = groups
                    .entry((name.clone(), origin as u8))
                    .or_insert_with(|| Group {
                        name,
                        origin,
                        lines: 0,
                        copies: 0,
                    });
                group.lines += lines;
                group.copies += 1;
            }
        } else if line.starts_with("define ") {
            let symbol = symbol(&line).unwrap_or_default();
            // rustc writes the readable name above the function.
            let name = if title.is_empty() { symbol } else { &title };
            let home = home(symbol, name);
            let origin = if home == consumer {
                Origin::Consumer
            } else if home.starts_with(library) {
                Origin::Library
            } else {
                Origin::Elsewhere
            };
            current = Some((item(name, consumer), origin, 1));
            title.clear();
        } else if let Some(comment) = line.strip_prefix("; ") {
            if !comment.starts_with("Function Attrs:") {
                title = comment.to_owned();
            }
        } else {
            title.clear();
        }
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by(|a, b| b.lines.cmp(&a.lines).then_with(|| a.name.cmp(&b.name)));
    Ok(groups)
}

fn symbol(define: &str) -> Option<&str> {
    let (_, rest) = define.split_once('@')?;
    let rest = rest.trim_start_matches('"');
    rest.split(['(', '"']).next()
}

/// The crate that has the source of a function.
fn home<'a>(symbol: &'a str, name: &'a str) -> &'a str {
    symbol
        .strip_prefix("_R")
        .and_then(|path| crate_of(path, 0, 0))
        .unwrap_or_else(|| {
            // A method that a trait provides: the trait's crate.
            let path = name.rsplit_once(" as ").map_or(name, |(_, path)| path);
            path.trim_start_matches('<')
                .split("::")
                .next()
                .unwrap_or_default()
        })
}

/// The crate that the path at `at` of a mangled name leads to, as in the
/// reference's "v0 symbol mangling". `None` for a method that a trait provides,
/// where the path of the trait comes after a type.
fn crate_of(path: &str, at: usize, depth: usize) -> Option<&str> {
    // A name refers back to what came before, so it cannot go round.
    if depth > 100 {
        return None;
    }
    let rest = path.get(at..)?;
    match rest.bytes().next()? {
        b'C' => {
            let (skipped, rest) = disambiguator(rest.get(1..)?);
            let digits = rest.find(|char: char| !char.is_ascii_digit())?;
            let length: usize = rest.get(..digits)?.parse().ok()?;
            let start = at + 1 + skipped + digits;
            let start = start + usize::from(path.as_bytes().get(start) == Some(&b'_'));
            path.get(start..start.checked_add(length)?)
        }
        // Something in a path, after the letter of its namespace.
        b'N' => crate_of(path, at + 2, depth + 1),
        b'I' => crate_of(path, at + 1, depth + 1),
        // An impl, and the module it is in.
        b'M' | b'X' => {
            let (skipped, _) = disambiguator(rest.get(1..)?);
            crate_of(path, at + 1 + skipped, depth + 1)
        }
        b'B' => {
            let (target, _) = base_62(rest.get(1..)?)?;
            crate_of(path, target, depth + 1)
        }
        _ => None,
    }
}

/// Skips the number that tells two of one name apart.
fn disambiguator(rest: &str) -> (usize, &str) {
    match rest.strip_prefix('s').and_then(base_62) {
        Some((_, after)) => (rest.len() - after.len(), after),
        None => (0, rest),
    }
}

fn base_62(text: &str) -> Option<(usize, &str)> {
    let (digits, after) = text.split_once('_')?;
    if digits.is_empty() {
        return Some((0, after));
    }
    let mut value = 0_usize;
    for digit in digits.bytes() {
        let digit = match digit {
            b'0'..=b'9' => digit - b'0',
            b'a'..=b'z' => digit - b'a' + 10,
            b'A'..=b'Z' => digit - b'A' + 36,
            _ => return None,
        };
        // Those that tell names apart are hashes and may not fit.
        value = value.wrapping_mul(62).wrapping_add(digit.into());
    }
    Some((value.wrapping_add(1), after))
}

/// A readable name without its type arguments, and with `_` for each type of
/// the consumer. What drop glue drops is kept, since all of it has one name.
fn item(name: &str, consumer: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    // The angle brackets around types and impls, which stay.
    let mut open = 0_usize;
    while let Some(char) = rest.chars().next() {
        if char == '<' {
            let arguments = out.ends_with("::")
                || out
                    .chars()
                    .last()
                    .is_some_and(|last| last.is_alphanumeric() || "_}".contains(last));
            if arguments && !out.ends_with("::drop_glue::") {
                out.truncate(out.trim_end_matches("::").len());
                rest = &rest[closing(rest)..];
                continue;
            }
            open += 1;
        } else if char == '>' && !out.ends_with('-') {
            open = open.saturating_sub(1);
        } else if open > 0
            && let Some(after) = rest
                .strip_prefix(consumer)
                .filter(|after| after.starts_with("::"))
        {
            let end = after
                .find(|char: char| !(char.is_alphanumeric() || "_:".contains(char)))
                .unwrap_or(after.len());
            out.push('_');
            // `::` before a closure or arguments is not part of the type.
            let end = after[..end].trim_end_matches(':').len();
            rest = &after[end..];
            continue;
        }
        out.push(char);
        rest = &rest[char.len_utf8()..];
    }
    out
}

/// Where the text after the angle bracket that closes the first one starts.
fn closing(text: &str) -> usize {
    let mut open = 0_usize;
    let mut last = ' ';
    for (at, char) in text.char_indices() {
        match char {
            '<' => open += 1,
            '>' if last != '-' => {
                open -= 1;
                if open == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        last = char;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_loses_its_arguments() {
        for (name, expected) in [
            ("<a::B<c::D>>::e::<F>", "<a::B>::e"),
            (
                "<app::x::Node as lib::Type>::go::{closure#0}",
                "<_ as lib::Type>::go::{closure#0}",
            ),
            (
                "<alloc::vec::Vec<app::Node> as lib::Type<u8>>::go",
                "<alloc::vec::Vec as lib::Type>::go",
            ),
            (
                "<fn(a::B) -> c::D as Fn<(X,)>>::call",
                "<fn(a::B) -> c::D as Fn>::call",
            ),
            (
                "core::ptr::drop_glue::<alloc::vec::Vec<app::Node>>",
                "core::ptr::drop_glue::<alloc::vec::Vec>",
            ),
            (
                "core::ptr::drop_glue::<<app::Node>::go::{closure#0}>",
                "core::ptr::drop_glue::<<_>::go::{closure#0}>",
            ),
            ("app::schema", "app::schema"),
        ] {
            assert_eq!(item(name, "app"), expected);
        }
    }

    #[test]
    fn the_home_of_a_function_is_in_its_symbol() {
        for (symbol, name, expected) in [
            // A generic method of an impl of another crate, for a local type.
            (
                "_RINvMNtCs9b_8foldhash4fastNtB3_1F1wmEC3app",
                "",
                "foldhash",
            ),
            // An impl in the crate a path refers back to.
            ("_RNvXs_B9_C3app", "", ""),
            ("_RNvXs1_NtC3app1xNtB6_1NNtC3lib1T2go", "", "app"),
            // A provided method.
            (
                "_RNvYNtC3app1NNtC3lib1T2go",
                "<app::N as lib::T>::go",
                "lib",
            ),
            ("main", "main", "main"),
        ] {
            assert_eq!(home(symbol, name), expected, "{symbol}");
        }
    }

    #[test]
    fn copies_are_added_up() {
        let file = "\
; <app::A as lib::T>::go
; Function Attrs: uwtable
define void @_RNvXC3appNtB2_1ANtC3lib1T2go(ptr %x) {
  ret void
}

; <app::B as lib::T>::go
define void @_RNvXC3appNtB2_1BNtC3lib1T2go() {
start:
  ret void
}

; lib::f::<u8>
define void @_RINvC3lib1fhEC3app() {
}
";
        let group = |name: &str, origin, lines, copies| Group {
            name: name.into(),
            origin,
            lines,
            copies,
        };
        assert_eq!(
            groups(file.as_bytes(), "app", "lib").unwrap(),
            [
                group("<_ as lib::T>::go", Origin::Consumer, 7, 2),
                group("lib::f", Origin::Library, 2, 1),
            ]
        );
    }
}
