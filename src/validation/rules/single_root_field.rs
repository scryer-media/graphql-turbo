// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::hash::HashSet;
use crate::{
    Name, Positioned,
    parser::types::{Directive, OperationDefinition, OperationType, Selection, SelectionSet},
    validation::visitor::{Visitor, VisitorContext},
};

/// Checks that a subscription has one field, whose stream it is.
///
/// The [specification](https://spec.graphql.org/September2025/#sec-Single-Root-Field)
/// does not let variables decide which one it is either.
#[derive(Default)]
pub struct SingleRootField;

impl<'a> Visitor<'a> for SingleRootField {
    fn enter_operation_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: Option<&'a Name>,
        operation_definition: &'a Positioned<OperationDefinition>,
    ) {
        if operation_definition.node.ty != OperationType::Subscription {
            return;
        }
        let mut root = Root {
            name,
            response_key: None,
            fragments: HashSet::default(),
        };
        root.check(ctx, &operation_definition.node.selection_set.node);
    }
}

struct Root<'a> {
    name: Option<&'a Name>,
    response_key: Option<&'a str>,
    fragments: HashSet<&'a str>,
}

impl<'a> Root<'a> {
    fn check(&mut self, ctx: &mut VisitorContext<'a>, selection_set: &'a SelectionSet) {
        // The selection sets that are entered, and what is left of them.
        let mut stack = vec![selection_set.items.iter()];
        while let Some(items) = stack.last_mut() {
            let Some(selection) = items.next() else {
                stack.pop();
                continue;
            };
            check_directives(ctx, selection.node.directives());
            match &selection.node {
                // `__typename` is refused by the visit of the fields.
                Selection::Field(field) if field.node.name.node.starts_with("__") => {}
                Selection::Field(field) => {
                    let key = field.node.response_key().node.as_str();
                    if *self.response_key.get_or_insert(key) != key {
                        ctx.report_error(
                            vec![field.pos],
                            match self.name {
                                Some(name) => format!(
                                    "Subscription \"{}\" must select only one root field.",
                                    crate::echo(&name)
                                ),
                                None => {
                                    "An anonymous subscription must select only one root field."
                                        .to_string()
                                }
                            },
                        );
                    }
                }
                Selection::InlineFragment(fragment) => {
                    stack.push(fragment.node.selection_set.node.items.iter());
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    if let Some(fragment) = ctx.fragment(name)
                        && self.fragments.insert(name)
                    {
                        stack.push(fragment.node.selection_set.node.items.iter());
                    }
                }
            }
        }
    }
}

fn check_directives(ctx: &mut VisitorContext<'_>, directives: &[Positioned<Directive>]) {
    for directive in directives {
        let name = &directive.node.name.node;
        if matches!(name.as_str(), "skip" | "include") {
            ctx.report_error(
                vec![directive.pos],
                format!("\"@{name}\" is not allowed on the root field of a subscription."),
            );
        }
    }
}
