// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The order of the errors of a response: that of their fields in the query.
//!
//! Fields are resolved side by side, and which of them comes to its error first
//! depends on what they wait for and on what earlier requests taught the plans.

use crate::{
    PathSegment, ServerError,
    document_cache::PreparedOperation,
    hash::{HashMap, HashSet},
    parser::types::{Selection, SelectionSet},
};

/// The selections that are made of one object, or of each one in a list.
struct Level<'a> {
    sets: Vec<&'a SelectionSet>,
    /// Empty until it is asked for a field.
    fields: HashMap<&'a str, Place<'a>>,
}

struct Place<'a> {
    /// How many fields are before it.
    number: usize,
    /// What is selected in it, at every place it is selected in.
    sets: Vec<&'a SelectionSet>,
    /// The level of that, once it was asked for.
    below: Option<usize>,
}

struct Order<'a> {
    operation: &'a PreparedOperation,
    levels: Vec<Level<'a>>,
}

/// Puts the errors in the order of the query, and those in a list in the order of
/// its items. Those of one place stay as they are.
#[inline]
pub(crate) fn sort_errors(errors: &mut [ServerError], operation: &PreparedOperation) {
    // Every response comes by here, and few have any.
    if errors.len() > 1 {
        sort_many(errors, operation);
    }
}

#[inline(never)]
fn sort_many(errors: &mut [ServerError], operation: &PreparedOperation) {
    let mut order = Order {
        operation,
        levels: vec![Level::new(vec![
            &operation.operation.node.selection_set.node,
        ])],
    };
    // Mostly they are in it already.
    if !order.is_kept_by(errors) {
        order.sort(errors);
    }
}

impl<'a> Order<'a> {
    fn is_kept_by(&mut self, errors: &[ServerError]) -> bool {
        let (mut before, mut key) = (Vec::new(), Vec::new());
        errors.iter().all(|error| {
            std::mem::swap(&mut before, &mut key);
            key.clear();
            self.add_key(error.path(), &mut key);
            before <= key
        })
    }

    fn sort(&mut self, errors: &mut [ServerError]) {
        // The keys are one after the other, each one from its start to that of the next.
        let mut keys = Vec::with_capacity(errors.iter().map(|error| error.path().len()).sum());
        let mut starts = Vec::with_capacity(errors.len());
        for error in &*errors {
            starts.push(keys.len());
            self.add_key(error.path(), &mut keys);
        }
        let key = |at: usize| {
            let start = starts.get(at).copied().unwrap_or(keys.len());
            let end = starts.get(at + 1).copied().unwrap_or(keys.len());
            (keys.get(start..end), at)
        };
        let mut order: Vec<usize> = (0..errors.len()).collect();
        order.sort_unstable_by(|one, other| key(*one).cmp(&key(*other)));
        for to in 0..order.len() {
            // What was there may have been moved, to where another one was taken from.
            let mut from = order[to];
            while from < to {
                from = order[from];
            }
            order[to] = from;
            errors.swap(to, from);
        }
    }

    /// Adds the number of each segment.
    fn add_key(&mut self, path: &[PathSegment], key: &mut Vec<usize>) {
        let mut level = Some(0);
        for segment in path {
            key.push(match segment {
                PathSegment::Index(index) => *index,
                PathSegment::Field(name) => {
                    let found = level.and_then(|level| self.field(level, name));
                    level = found.map(|(_, below)| below);
                    // A resolver may give its error any path.
                    found.map_or(usize::MAX, |(number, _)| number)
                }
            });
        }
    }

    /// The number of a field, and the level below it.
    fn field(&mut self, at: usize, name: &str) -> Option<(usize, usize)> {
        let next = self.levels.len();
        let level = self.levels.get_mut(at)?;
        if level.fields.is_empty() {
            level.number_fields(self.operation);
        }
        let place = level.fields.get_mut(name)?;
        let below = *place.below.get_or_insert(next);
        if below == next {
            let sets = std::mem::take(&mut place.sets);
            let number = place.number;
            self.levels.push(Level::new(sets));
            return Some((number, below));
        }
        Some((place.number, below))
    }
}

impl<'a> Level<'a> {
    fn new(sets: Vec<&'a SelectionSet>) -> Self {
        Self {
            sets,
            fields: HashMap::default(),
        }
    }

    fn number_fields(&mut self, operation: &'a PreparedOperation) {
        // A fragment that was seen has nothing new.
        let mut fragments = HashSet::default();
        for set in &self.sets {
            let mut open = vec![set.items.iter()];
            while let Some(items) = open.last_mut() {
                let Some(selection) = items.next() else {
                    open.pop();
                    continue;
                };
                match &selection.node {
                    Selection::Field(field) => {
                        let number = self.fields.len();
                        self.fields
                            .entry(&field.node.response_key().node)
                            .or_insert_with(|| Place {
                                number,
                                sets: Vec::new(),
                                below: None,
                            })
                            .sets
                            .push(&field.node.selection_set.node);
                    }
                    Selection::InlineFragment(fragment) => {
                        open.push(fragment.node.selection_set.node.items.iter());
                    }
                    Selection::FragmentSpread(spread) => {
                        let name = &spread.node.fragment_name.node;
                        if let Some(fragment) = operation.fragments.get(name)
                            && fragments.insert(name)
                        {
                            open.push(fragment.node.selection_set.node.items.iter());
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_query;

    /// An error at a path such as `rows.2.id`.
    fn at(path: &str, message: &str) -> ServerError {
        let path = path.split('.').filter(|segment| !segment.is_empty());
        let path = path.map(|segment| match segment.parse() {
            Ok(index) => PathSegment::Index(index),
            Err(_) => PathSegment::Field(segment.to_owned()),
        });
        ServerError::new(message, None).with_path(path.collect())
    }

    fn sorted(errors: &[(&str, &str)]) -> String {
        let query = "{ first rows { b ...F a } last } fragment F on Row { c a b { d } }";
        let operation = PreparedOperation::new(
            parse_query(query).unwrap(),
            None,
            None,
            #[cfg(feature = "incremental-delivery")]
            true,
        );
        let mut errors: Vec<_> = errors.iter().map(|(path, name)| at(path, name)).collect();
        sort_errors(&mut errors, &operation.ok().unwrap());
        let names: Vec<_> = errors.iter().map(|error| error.message.as_str()).collect();
        names.join(" ")
    }

    #[test]
    fn errors_are_in_the_order_of_the_query() {
        // In it already, with two at one place, and with one that has no path.
        let kept = [
            ("", "none"),
            ("first", "first"),
            ("rows", "rows"),
            ("rows.0.b", "0b"),
            ("rows.0.b.d", "0bd"),
            ("rows.0.c", "0c"),
            ("rows.0.a", "0a"),
            ("rows.2.b", "2b"),
            ("rows.2.b", "again"),
            ("rows.10.b", "10b"),
            ("last", "last"),
            // Not in the query, so nobody knows what is before it.
            ("other", "other"),
            ("another", "another"),
        ];
        let expected = "none first rows 0b 0bd 0c 0a 2b again 10b last other another";
        assert_eq!(sorted(&kept), expected);

        // Every way to begin with another one of them. Those of one place stay as they
        // came, and so do those that are not in the query.
        for by in 1..kept.len() {
            let mut errors = kept;
            errors.rotate_left(by);
            let expected = match by {
                8 => expected.replace("2b again", "again 2b"),
                12 => expected.replace("other another", "another other"),
                _ => expected.to_owned(),
            };
            assert_eq!(sorted(&errors), expected, "{by}");
        }
        let mut errors = kept;
        errors.reverse();
        assert_eq!(
            sorted(&errors),
            "none first rows 0b 0bd 0c 0a again 2b 10b last another other"
        );
    }

    #[test]
    fn few_errors_are_sorted_as_well() {
        assert_eq!(sorted(&[]), "");
        assert_eq!(sorted(&[("last", "one")]), "one");
        assert_eq!(sorted(&[("last", "one"), ("first", "two")]), "two one");
        assert_eq!(sorted(&[("last", "one"), ("last", "two")]), "one two");
    }
}
