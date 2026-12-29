// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How many items a document has that the parser did not count.

use super::*;

/// Goes through a document. What is in something else waits in a list, so a document that no
/// parser made may be nested as deep as it likes.
#[derive(Default)]
struct Items<'a> {
    count: usize,
    selection_sets: Vec<&'a SelectionSet>,
    values: Vec<&'a Value>,
    const_values: Vec<&'a ConstValue>,
}

impl<'a> Items<'a> {
    fn directives(&mut self, directives: &'a [Positioned<Directive>]) {
        self.count += directives.len();
        for directive in directives {
            self.arguments(&directive.node.arguments);
        }
    }

    fn arguments(&mut self, arguments: &'a [(Positioned<Name>, Positioned<Value>)]) {
        self.count += arguments.len();
        for (_, value) in arguments {
            self.value(&value.node);
        }
    }

    fn value(&mut self, value: &'a Value) {
        if matches!(value, Value::List(_) | Value::Object(_)) {
            self.values.push(value);
        }
    }

    fn const_value(&mut self, value: &'a ConstValue) {
        if matches!(value, ConstValue::List(_) | ConstValue::Object(_)) {
            self.const_values.push(value);
        }
    }

    fn variable(&mut self, variable: &'a VariableDefinition) {
        let mut ty = &variable.var_type.node;
        while let BaseType::List(inner) = &ty.base {
            self.count += 1;
            ty = inner;
        }
        if let Some(value) = &variable.default_value {
            self.const_value(&value.node);
        }
        self.directives(&variable.directives);
    }

    fn selection_set(&mut self, set: &'a SelectionSet) {
        self.count += set.items.len();
        for selection in set.items.iter() {
            self.directives(selection.node.directives());
            let nested = match &selection.node {
                Selection::Field(field) => {
                    self.arguments(&field.node.arguments);
                    &field.node.selection_set.node
                }
                Selection::InlineFragment(fragment) => &fragment.node.selection_set.node,
                Selection::FragmentSpread(_) => continue,
            };
            if !nested.items.is_empty() {
                self.selection_sets.push(nested);
            }
        }
    }

    fn finish(mut self) -> usize {
        while let Some(set) = self.selection_sets.pop() {
            self.selection_set(set);
        }
        while let Some(value) = self.values.pop() {
            match value {
                Value::List(items) => {
                    self.count += items.len();
                    items.iter().for_each(|item| self.value(item));
                }
                Value::Object(fields) => {
                    self.count += fields.len();
                    fields.values().for_each(|field| self.value(field));
                }
                _ => {}
            }
        }
        while let Some(value) = self.const_values.pop() {
            match value {
                ConstValue::List(items) => {
                    self.count += items.len();
                    items.iter().for_each(|item| self.const_value(item));
                }
                ConstValue::Object(fields) => {
                    self.count += fields.len();
                    fields.values().for_each(|field| self.const_value(field));
                }
                _ => {}
            }
        }
        self.count
    }
}

impl ExecutableDocument {
    /// How many items it has, which is as many as an [`ItemBudget`](crate::ItemBudget) counts
    /// when its text is parsed. This goes through all of it, so it is for a document whose
    /// items nobody counted.
    #[doc(hidden)] // For `graphql-turbo`.
    #[must_use]
    pub fn count_items(&self) -> usize {
        let mut items = Items::default();
        for (_, operation) in self.operations.iter() {
            let operation = &operation.node;
            items.count += 1 + operation.variable_definitions.len();
            for variable in &operation.variable_definitions {
                items.variable(&variable.node);
            }
            items.directives(&operation.directives);
            items.selection_sets.push(&operation.selection_set.node);
        }
        for fragment in self.fragments.values() {
            items.count += 1;
            items.directives(&fragment.node.directives);
            items.selection_sets.push(&fragment.node.selection_set.node);
        }
        items.finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::{ItemBudget, parse_query_within};

    #[test]
    fn there_are_as_many_as_the_parser_counts() {
        for (query, items) in [
            ("{ a }", 2),
            ("query A { a } query B { a ...F } fragment F on T { b }", 7),
            ("{ a(b: 1) { c(d: 2, e: 3) { f } } }", 7),
            ("{ a(b: [1, [2, 3], []]) }", 8),
            ("{ a(b: { c: { d: [$x] }, e: null }) }", 7),
            (
                "{ ... on T @a(b: [1]) { c } ... { d @e } ...F @g(h: 1) }",
                12,
            ),
            ("query($a: [[Int!]!]!, $b: Int = 1) { c }", 6),
            (
                "query($a: [A] = [{ b: [1, 2] }, null] @c(d: [1])) { e }",
                12,
            ),
            ("query A @b(c: { d: 1 }) { e } fragment F on T @g { h }", 8),
            ("\"text\" query A(\"text\" $a: Int) { b: c }", 3),
        ] {
            let mut budget = ItemBudget::new(100);
            let document = parse_query_within(query, &mut budget, 128).unwrap();
            assert_eq!(100 - budget.left(), items, "{query}");
            assert_eq!(document.count_items(), items, "{query}");
        }
    }
}
