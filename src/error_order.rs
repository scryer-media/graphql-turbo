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
pub(crate) fn sort_errors(errors: &mut [ServerError], operation: &PreparedOperation) {
    if errors.len() < 2 {
        return;
    }
    let mut order = Order {
        operation,
        levels: vec![Level::new(vec![
            &operation.operation.node.selection_set.node,
        ])],
    };
    errors.sort_by_cached_key(|error| order.key(error.path()));
}

impl<'a> Order<'a> {
    fn key(&mut self, path: &[PathSegment]) -> Vec<usize> {
        let mut level = Some(0);
        let mut key = Vec::with_capacity(path.len());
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
        key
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
