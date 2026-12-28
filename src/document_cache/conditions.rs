// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Value;

use super::{has_condition, is_condition};
use crate::{
    Name,
    hash::HashSet,
    parser::types::{ExecutableDocument, Selection, SelectionSet},
};

/// The variables that the `@skip` and `@include` of a document ask for, by where they are,
/// so that a request only looks at those of its operation.
#[derive(Default)]
pub(super) struct ConditionIndex {
    /// The operations, and then the fragments. None if the document has no condition.
    definitions: Vec<Conditional>,
    /// Those of all definitions, one after the other. Each has one once.
    variables: Vec<Name>,
    /// The fragments that are spread, in the same way, by where they are in `definitions`.
    spreads: Vec<usize>,
}

/// What is directly in an operation or a fragment.
struct Conditional {
    /// Whether it has a condition, which may be one without a variable.
    has_condition: bool,
    /// Where its variables end, which begin where those of the one before it do.
    variables: usize,
    spreads: usize,
}

impl ConditionIndex {
    /// Goes over the document once, and over one with a condition once more.
    pub(super) fn new(document: &ExecutableDocument) -> Self {
        let operations = document.operations.iter();
        let operations = operations.map(|(_, operation)| &operation.node.selection_set.node);
        let mut sets: Vec<_> = operations.collect();
        let mut found = Found {
            operations: sets.len(),
            ..Default::default()
        };
        let fragments = document.fragments.values();
        sets.extend(fragments.map(|fragment| &fragment.node.selection_set.node));
        let mut index = Self::default();
        if !sets.iter().any(|set| has_condition(set)) {
            return index;
        }
        for set in sets {
            found.variables.clear();
            found.spreads.clear();
            let has_condition = index.collect(document, set, &mut found);
            index.definitions.push(Conditional {
                has_condition,
                variables: index.variables.len(),
                spreads: index.spreads.len(),
            });
        }
        index
    }

    /// Says whether there is a condition.
    fn collect<'a>(
        &mut self,
        document: &'a ExecutableDocument,
        set: &'a SelectionSet,
        found: &mut Found<'a>,
    ) -> bool {
        let mut has_condition = false;
        for selection in &set.items {
            for directive in selection.node.directives() {
                if !is_condition(&directive.node) {
                    continue;
                }
                has_condition = true;
                if let Some(condition) = directive.node.get_argument("if")
                    && let Value::Variable(name) = &condition.node
                    && found.variables.insert(name)
                {
                    self.variables.push(name.clone());
                }
            }
            let inside = match &selection.node {
                Selection::Field(field) => &field.node.selection_set,
                Selection::InlineFragment(fragment) => &fragment.node.selection_set,
                Selection::FragmentSpread(spread) => {
                    let name = &spread.node.fragment_name.node;
                    if let Some(at) = document.fragments.get_index_of(name)
                        && found.spreads.insert(at)
                    {
                        self.spreads.push(found.operations + at);
                    }
                    continue;
                }
            };
            has_condition |= self.collect(document, &inside.node, found);
        }
        has_condition
    }

    /// How many bytes it takes, with the values that are kept for each way to run an
    /// operation.
    #[cfg(feature = "resolvers")]
    pub(super) fn size(&self, ways: usize) -> usize {
        size_of_val(&*self.definitions)
            + self.variables.len() * (size_of::<Name>() + ways)
            + size_of_val(&*self.spreads)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// The values of all variables that decide what an operation skips, itself or in a
    /// fragment that it leads to. `None` if it has no condition.
    pub(super) fn values(
        &self,
        operation: usize,
        value: impl Fn(&Name) -> Option<bool>,
    ) -> Option<Vec<Option<bool>>> {
        let mut has_condition = false;
        let mut values = Vec::new();
        // An operation is not spread, so it is not there again.
        let mut seen = HashSet::default();
        let mut next = vec![operation];
        while let Some(at) = next.pop() {
            let Some(own) = self.definitions.get(at) else {
                continue;
            };
            has_condition |= own.has_condition;
            let before = at.checked_sub(1).and_then(|at| self.definitions.get(at));
            let (variables, spreads) =
                before.map_or((0, 0), |before| (before.variables, before.spreads));
            let variables = self.variables.get(variables..own.variables);
            values.extend(variables.unwrap_or_default().iter().map(&value));
            let spreads = self.spreads.get(spreads..own.spreads).unwrap_or_default();
            next.extend(spreads.iter().copied().filter(|at| seen.insert(*at)));
        }
        has_condition.then_some(values)
    }
}

/// What was found in one definition already.
#[derive(Default)]
struct Found<'a> {
    variables: HashSet<&'a Name>,
    spreads: HashSet<usize>,
    /// How many operations there are before the fragments.
    operations: usize,
}
