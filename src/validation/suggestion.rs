use std::fmt::Write;

use crate::hash::HashMap;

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

pub fn make_suggestion<I, A>(prefix: &str, options: I, input: &str) -> Option<String>
where
    I: IntoIterator<Item = A>,
    A: AsRef<str>,
{
    let mut selected = Vec::new();
    let mut distances = HashMap::default();

    for opt in options {
        // One that is this much shorter is never close enough, and a client can
        // send a very long name.
        if input.len() >= opt.as_ref().len().saturating_mul(2) {
            continue;
        }
        let opt = opt.as_ref().to_string();
        let threshold = (input.len() / 2).max((opt.len() / 2).max(1));
        // They differ by this much at least. A name in a query can be very long.
        if input.len().abs_diff(opt.len()) >= threshold {
            continue;
        }
        let distance = levenshtein_distance(input, &opt);
        if distance < threshold {
            selected.push(opt.clone());
            distances.insert(opt, distance);
        }
    }

    if selected.is_empty() {
        return None;
    }
    selected.sort_by(|a, b| distances[a].cmp(&distances[b]));
    selected.truncate(MAX_SUGGESTIONS);

    let mut suggestion =
        String::with_capacity(prefix.len() + selected.iter().map(|s| s.len() + 5).sum::<usize>());
    suggestion.push_str(prefix);
    suggestion.push(' ');

    for (i, s) in selected.iter().enumerate() {
        if i != 0 {
            suggestion.push_str(", ");
        }
        write!(suggestion, "\"{}\"", s).unwrap();
    }

    suggestion.push('?');

    Some(suggestion)
}
