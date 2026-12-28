// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::Write;

use crate::hash::HashMap;

const MAX_SUGGESTIONS: usize = 5;

/// How many pairs of letters are compared at most for the errors of one document. A
/// name takes its length times that of each name that it may be. This is enough for
/// some dozens of wrong names on a type with a thousand fields.
const MAX_LETTERS: usize = 1 << 21;

/// The suggestions for the errors of one document.
pub(crate) struct Suggestions<'a> {
    /// How many more pairs of letters may be compared.
    left: usize,
    /// What was found, by what the name was looked for in, and the name.
    found: HashMap<(usize, &'a str), String>,
}

impl Default for Suggestions<'_> {
    fn default() -> Self {
        Self {
            left: MAX_LETTERS,
            found: HashMap::default(),
        }
    }
}

impl<'a> Suggestions<'a> {
    /// The end of an error for a name that is not one of `names`. It is empty if there
    /// is none like it, or once too much was compared.
    pub(crate) fn get<'n>(
        &mut self,
        on: usize,
        mut names: impl Iterator<Item = &'n str>,
        input: &'a str,
    ) -> String {
        if let Some(found) = self.found.get(&(on, input)) {
            return found.clone();
        }
        let suggestion =
            make_suggestion(" Did you mean", &mut names, input, &mut self.left).unwrap_or_default();
        self.found.insert((on, input), suggestion.clone());
        suggestion
    }
}

#[cfg(test)]
thread_local! {
    /// How many letters were compared on this thread.
    pub(crate) static LETTERS_COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Uses up some of what is left. If that is not enough, nothing is left.
fn spend(left: &mut usize, letters: usize) -> Option<()> {
    let rest = left.checked_sub(letters);
    *left = rest.unwrap_or(0);
    rest.map(drop)
}

/// How many letters are to be changed, or `threshold` if it is not less than that.
/// `None` if there are more to compare than `left`.
fn levenshtein_distance(
    s1: &str,
    s2: &str,
    threshold: usize,
    column: &mut Vec<usize>,
    left: &mut usize,
) -> Option<usize> {
    column.clear();
    column.extend(0..=s1.len());
    for (x, rx) in s2.bytes().enumerate() {
        spend(left, s1.len())?;
        #[cfg(test)]
        LETTERS_COMPARED.set(LETTERS_COMPARED.get() + s1.len());
        column[0] = x + 1;
        let mut lastdiag = x;
        let mut least = x + 1;
        for (y, ry) in s1.bytes().enumerate() {
            let olddiag = column[y + 1];
            if rx != ry {
                lastdiag += 1;
            }
            column[y + 1] = (column[y + 1] + 1).min((column[y] + 1).min(lastdiag));
            least = least.min(column[y + 1]);
            lastdiag = olddiag;
        }
        // It does not get less from here on.
        if least >= threshold {
            return Some(threshold);
        }
    }
    Some(column[s1.len()])
}

/// The names in `options` that are the most like `input`. This is `None` if there are
/// none, or once it takes more than what is `left`.
fn make_suggestion(
    prefix: &str,
    options: &mut dyn Iterator<Item = &str>,
    input: &str,
    left: &mut usize,
) -> Option<String> {
    // The closest one is first, and those that are as close are in their order.
    let mut selected = Vec::<(usize, &str)>::new();
    let mut column = Vec::new();

    for opt in options {
        spend(left, 1)?;
        // One that is this much shorter is never close enough, and a client can
        // send a very long name.
        if input.len() >= opt.len().saturating_mul(2) {
            continue;
        }
        let threshold = (input.len() / 2).max((opt.len() / 2).max(1));
        // They differ by this much at least. A name in a query can be very long.
        if input.len().abs_diff(opt.len()) >= threshold {
            continue;
        }
        let distance = levenshtein_distance(input, opt, threshold, &mut column, left)?;
        if distance < threshold {
            let at = selected.partition_point(|(other, _)| *other <= distance);
            if at < MAX_SUGGESTIONS {
                selected.truncate(MAX_SUGGESTIONS - 1);
                selected.insert(at, (distance, opt));
            }
        }
    }

    if selected.is_empty() {
        return None;
    }

    let mut suggestion = String::with_capacity(
        prefix.len() + selected.iter().map(|(_, s)| s.len() + 5).sum::<usize>(),
    );
    suggestion.push_str(prefix);
    suggestion.push(' ');

    for (i, (_, s)) in selected.iter().enumerate() {
        if i != 0 {
            suggestion.push_str(", ");
        }
        write!(suggestion, "\"{}\"", s).unwrap();
    }

    suggestion.push('?');

    Some(suggestion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_the_closest_names_first() {
        let suggest = |names: &[&str], input| {
            let mut left = MAX_LETTERS;
            make_suggestion("Is it", &mut names.iter().copied(), input, &mut left)
                .unwrap_or_default()
        };
        assert_eq!(suggest(&["other", "naming"], "ab"), "");
        assert_eq!(
            suggest(
                &["naxx", "namx", "nome", "name", "names", "nam", "game"],
                "name"
            ),
            "Is it \"name\", \"namx\", \"nome\", \"names\", \"nam\"?"
        );
    }
}
