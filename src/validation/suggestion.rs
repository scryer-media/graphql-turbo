// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::Write;

const MAX_SUGGESTIONS: usize = 5;

fn levenshtein_distance(s1: &str, s2: &str) -> usize {
    let mut column: Vec<_> = (0..=s1.len()).collect();
    for (x, rx) in s2.bytes().enumerate() {
        column[0] = x + 1;
        let mut lastdiag = x;
        for (y, ry) in s1.bytes().enumerate() {
            let olddiag = column[y + 1];
            if rx != ry {
                lastdiag += 1;
            }
            column[y + 1] = (column[y + 1] + 1).min((column[y] + 1).min(lastdiag));
            lastdiag = olddiag;
        }
    }
    column[s1.len()]
}

pub fn make_suggestion(
    prefix: &str,
    options: &mut dyn Iterator<Item = &str>,
    input: &str,
) -> Option<String> {
    // The closest one is first, and those that are as close are in their order.
    let mut selected = Vec::<(usize, &str)>::new();

    for opt in options {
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
        let distance = levenshtein_distance(input, opt);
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
            make_suggestion("Is it", &mut names.iter().copied(), input).unwrap_or_default()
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
