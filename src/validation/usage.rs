// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the operations and fragments of a document use.
//!
//! Several rules follow the fragments from an operation, and have to know which
//! variables are used on the way. The visit notes that once for all of them, in
//! lists that hold it for one definition after the other.
//!
//! None of this recurses from one fragment into the next: a document can have a
//! chain of them that is longer than the stack is deep.

use std::ops::Range;

use graphql_turbo_value::Value;

use crate::hash::HashMap;
use crate::{
    Name, Pos, Positioned,
    budget::{Stepped, Walked},
    parser::types::{
        ExecutableDocument, FragmentDefinition, FragmentSpread, OperationDefinition,
        VariableDefinition,
    },
    registry::MetaTypeName,
    validation::Limits,
};

#[derive(Copy, Clone)]
pub(crate) enum Definition<'a> {
    Fragment(&'a Name, &'a Positioned<FragmentDefinition>),
    Operation(Option<&'a Name>, &'a Positioned<OperationDefinition>),
}

impl Definition<'_> {
    fn pos(&self) -> Pos {
        match self {
            Definition::Fragment(_, fragment) => fragment.pos,
            Definition::Operation(_, operation) => operation.pos,
        }
    }
}

/// Where the entries of a definition begin. They end where those of the next one
/// begin.
#[derive(Copy, Clone, Default)]
struct Starts {
    spreads: usize,
    variables: usize,
    positions: usize,
}

impl Starts {
    fn total(&self) -> usize {
        self.spreads + self.variables + self.positions
    }
}

pub(crate) struct Spread<'a> {
    pub(crate) name: &'a str,
    pub(crate) pos: Pos,
    /// The index of the fragment, if there is one with the name.
    pub(crate) fragment: Option<usize>,
}

/// A variable in the value of an argument.
pub(crate) struct VariableUse<'a> {
    pub(crate) name: &'a str,
    /// Where the argument is.
    pub(crate) pos: Pos,
}

/// A variable in a position that has a type.
pub(crate) struct VariablePosition<'a> {
    pub(crate) name: &'a str,
    /// Where the field or directive is that has the argument.
    pub(crate) pos: Pos,
    pub(crate) ty: MetaTypeName<'a>,
    /// Whether the position has a default, which stands for an omitted variable.
    pub(crate) has_default: bool,
    /// The name of the OneOf input object that the position is a field of.
    pub(crate) one_of: Option<&'a str>,
}

#[derive(Default)]
pub(crate) struct Usage<'a> {
    /// The fragments and then the operations, each in the order of the document.
    definitions: Vec<(Definition<'a>, Starts)>,
    /// The fragments by name, if there are any.
    fragments: Option<HashMap<&'a str, usize>>,
    fragment_count: usize,
    spreads: Vec<Spread<'a>>,
    variables: Vec<VariableUse<'a>>,
    positions: Vec<VariablePosition<'a>>,
}

impl<'a> Usage<'a> {
    pub(crate) fn new(doc: &'a ExecutableDocument) -> Self {
        let fragments = doc.fragments.iter();
        let operations = doc.operations.iter();
        let count = fragments.len();
        let unread = |definition| (definition, Starts::default());
        let mut definitions = Vec::with_capacity(count + 1);
        definitions
            .extend(fragments.map(|(name, fragment)| unread(Definition::Fragment(name, fragment))));
        definitions.extend(
            operations.map(|(name, operation)| unread(Definition::Operation(name, operation))),
        );
        let (fragments, operations) = definitions.split_at_mut(count);
        for part in [fragments, operations] {
            part.sort_by_key(|(definition, _)| definition.pos());
        }

        let names = definitions[..count].iter().enumerate();
        let names = names.filter_map(|(index, (definition, _))| match definition {
            Definition::Fragment(name, _) => Some((name.as_str(), index)),
            Definition::Operation(..) => None,
        });
        Self {
            fragments: (count > 0).then(|| names.collect()),
            fragment_count: count,
            definitions,
            ..Self::default()
        }
    }

    /// The index of a fragment.
    pub(crate) fn fragment(&self, name: &str) -> Option<usize> {
        self.fragments.as_ref()?.get(name).copied()
    }

    /// The indices of the fragments and the operations.
    pub(crate) fn definitions(&self) -> Range<usize> {
        0..self.definitions.len()
    }

    pub(crate) fn fragments(&self) -> Range<usize> {
        0..self.fragment_count
    }

    pub(crate) fn operations(&self) -> Range<usize> {
        self.fragment_count..self.definitions.len()
    }

    pub(crate) fn definition(&self, index: usize) -> Definition<'a> {
        self.definitions[index].0
    }

    pub(crate) fn operation(
        &self,
        index: usize,
    ) -> (Option<&'a Name>, &'a Positioned<OperationDefinition>) {
        match self.definition(index) {
            Definition::Operation(name, operation) => (name, operation),
            Definition::Fragment(..) => unreachable!("the index is of a fragment"),
        }
    }

    /// What is noted from here on is used by this definition. They have to be
    /// entered in the order of their indices.
    pub(crate) fn enter(&mut self, index: usize) {
        self.definitions[index].1 = self.ends();
    }

    pub(crate) fn note_spread(&mut self, spread: &'a Positioned<FragmentSpread>) {
        let name = spread.node.fragment_name.node.as_str();
        self.spreads.push(Spread {
            name,
            pos: spread.pos,
            fragment: self.fragment(name),
        });
    }

    pub(crate) fn note_argument(&mut self, pos: Pos, value: &'a Value) {
        match value {
            Value::Variable(name) => self.variables.push(VariableUse { name, pos }),
            Value::List(values) => {
                for value in values {
                    self.note_argument(pos, value);
                }
            }
            Value::Object(values) => {
                for value in values.values() {
                    self.note_argument(pos, value);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn note_position(&mut self, position: VariablePosition<'a>) {
        self.positions.push(position);
    }

    /// Whether a variable is in the literal of a scalar, or anywhere else that has
    /// no type for it.
    pub(crate) fn has_untyped_variables(&self) -> bool {
        self.positions.len() < self.variables.len()
    }

    fn ends(&self) -> Starts {
        Starts {
            spreads: self.spreads.len(),
            variables: self.variables.len(),
            positions: self.positions.len(),
        }
    }

    fn bounds(&self, index: usize) -> (Starts, Starts) {
        let next = self.definitions.get(index + 1);
        (
            self.definitions[index].1,
            next.map_or_else(|| self.ends(), |(_, starts)| *starts),
        )
    }

    /// How many entries a definition has.
    fn len(&self, index: usize) -> usize {
        let (start, end) = self.bounds(index);
        1 + end.total() - start.total()
    }

    fn total(&self) -> usize {
        self.definitions.len() + self.ends().total()
    }

    pub(crate) fn spreads(&self, index: usize) -> &[Spread<'a>] {
        let (start, end) = self.bounds(index);
        &self.spreads[start.spreads..end.spreads]
    }

    pub(crate) fn variables(&self, index: usize) -> &[VariableUse<'a>] {
        let (start, end) = self.bounds(index);
        &self.variables[start.variables..end.variables]
    }

    pub(crate) fn positions(&self, index: usize) -> &[VariablePosition<'a>] {
        let (start, end) = self.bounds(index);
        &self.positions[start.positions..end.positions]
    }
}

/// Finds the fragments that definitions lead to.
#[derive(Default)]
pub(crate) struct Reached {
    /// The definitions, each before those that it leads to.
    order: Vec<usize>,
    /// The one that leads nowhere, if no definition spreads a fragment.
    only: Option<[usize; 1]>,
    seen: Vec<bool>,
    pending: Vec<usize>,
    /// The definition that all of them are reached from, if it is one.
    from: Option<usize>,
    /// How much the definitions that were reached use.
    walked: Walked,
    is_exhausted: bool,
}

impl Reached {
    /// Whether too much was gone through.
    pub(crate) const fn is_exhausted(&self) -> bool {
        self.is_exhausted
    }

    /// Lets a rule go on that counts what it `walked` itself, and at least `entries` of
    /// it for one operation.
    pub(crate) fn go_on(
        &mut self,
        walked: &Walked,
        entries: usize,
        limits: &Limits,
    ) -> Option<Stepped> {
        let stepped = walked.go_on(entries, limits);
        self.is_exhausted |= stepped.is_none();
        stepped.filter(|_| !self.is_exhausted)
    }

    /// Goes on from another definition. What was reached before is not again.
    // It needs no step: a definition is gone into once, however often this is called.
    pub(crate) fn follow(&mut self, usage: &Usage<'_>, from: usize) {
        self.go_from(usage, from);
    }

    fn go_from(&mut self, usage: &Usage<'_>, from: usize) {
        self.from = None;
        self.only = None;
        self.seen.resize(usage.definitions.len(), false);
        self.pending.push(from);
        while let Some(index) = self.pending.pop() {
            if std::mem::replace(&mut self.seen[index], true) {
                continue;
            }
            self.order.push(index);
            self.walked.add(usage.len(index));
            let spreads = usage.spreads(index).iter().rev();
            self.pending
                .extend(spreads.filter_map(|spread| spread.fragment));
        }
    }

    /// The definition itself and all that it leads to. Nothing any more once too
    /// much was gone through.
    pub(crate) fn only_from(
        &mut self,
        usage: &Usage<'_>,
        from: usize,
        limits: &Limits,
    ) -> &[usize] {
        // Most documents have one operation, which several rules ask for.
        if self.from != Some(from) {
            // All that was seen is forgotten here, so this is where it is asked whether it
            // may be gone through again.
            if self.walked.go_on(usage.total(), limits).is_none() || self.is_exhausted {
                self.is_exhausted = true;
                return &[];
            }
            if usage.spreads.is_empty() {
                self.only = Some([from]);
                self.walked.add(usage.len(from));
            } else {
                for index in self.order.drain(..) {
                    self.seen[index] = false;
                }
                self.go_from(usage, from);
            }
            self.from = Some(from);
        }
        self.only.as_ref().map_or(&self.order, |only| only)
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.seen.get(index).copied().unwrap_or_default()
    }
}

/// Whether the names are the same. A document has the text of each name once.
fn is_same(name: &str, other: &str) -> bool {
    std::ptr::eq(name, other) || name == other
}

/// Where the variables of an operation are, by name. Only for many of them, few
/// are found sooner without.
#[derive(Default)]
pub(crate) struct DefinitionIndex(Option<HashMap<Name, usize>>);

impl DefinitionIndex {
    const FEW: usize = 8;

    pub(crate) fn new(definitions: &[Positioned<VariableDefinition>]) -> Self {
        if definitions.len() <= Self::FEW {
            return Self(None);
        }
        let mut index = HashMap::default();
        index.reserve(definitions.len());
        for (at, definition) in definitions.iter().enumerate() {
            index.entry(definition.node.name.node.clone()).or_insert(at);
        }
        Self(Some(index))
    }

    /// The index of the first one with the name.
    fn position(
        &self,
        definitions: &[Positioned<VariableDefinition>],
        name: &str,
    ) -> Option<usize> {
        if let Some(index) = &self.0 {
            return index.get(name).copied();
        }
        definitions
            .iter()
            .position(|definition| is_same(&definition.node.name.node, name))
    }

    /// The first one with the name, in the definitions that this was made of.
    pub(crate) fn find<'d>(
        &self,
        definitions: &'d [Positioned<VariableDefinition>],
        name: &str,
    ) -> Option<&'d Positioned<VariableDefinition>> {
        definitions.get(self.position(definitions, name)?)
    }

    /// About how many bytes it takes.
    pub(crate) fn size(&self) -> usize {
        self.0.as_ref().map_or(0, HashMap::capacity) * (size_of::<(Name, usize)>() + 1)
    }
}

/// The variables of an operation by name.
pub(crate) struct Variables<'a> {
    definitions: &'a [Positioned<VariableDefinition>],
    index: DefinitionIndex,
}

impl<'a> Variables<'a> {
    pub(crate) fn new(definitions: &'a [Positioned<VariableDefinition>]) -> Self {
        Self {
            definitions,
            index: DefinitionIndex::new(definitions),
        }
    }

    /// The index of the first one with the name.
    pub(crate) fn find(&self, name: &str) -> Option<usize> {
        self.index.position(self.definitions, name)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&'a Positioned<VariableDefinition>> {
        self.index.find(self.definitions, name)
    }
}
