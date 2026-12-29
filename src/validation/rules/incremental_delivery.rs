// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The rules for `@defer` and `@stream`.

use std::slice;

use graphql_turbo_value::Value;

use crate::hash::HashSet;
use crate::{
    ErrorCode, Positioned,
    model::__DirectiveLocation,
    parser::{
        __private::plan::LaterDirective,
        types::{Directive, ExecutableDocument, OperationType, Selection, SelectionSet},
    },
    registry::MetaTypeName,
    validation::visitor::{RuleError, Visitor, VisitorContext},
};

fn is_later(directive: &Directive) -> bool {
    LaterDirective::named(&directive.name.node).is_some()
}

/// Checks that nothing at the root of a mutation or a subscription comes later, and that
/// nothing in a subscription does that a client cannot turn off.
///
/// What a variable turns on in a subscription is refused when it runs.
#[derive(Default)]
pub struct IncrementalOperations {
    /// Whether the document has one of the directives. Most do not, and nothing is gone
    /// through for them.
    has_later: bool,
}

impl<'a> Visitor<'a> for IncrementalOperations {
    fn enter_directive(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        directive: &'a Positioned<Directive>,
    ) {
        self.has_later |= is_later(&directive.node);
    }

    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
        if !self.has_later {
            return;
        }
        // A fragment has the same errors wherever it is spread, so each is gone into once
        // for all operations.
        let (mut at_root, mut in_subscriptions) = (Walk::default(), Walk::default());
        for (_, operation) in doc.operations.iter() {
            let selection_set = &operation.node.selection_set.node;
            match operation.node.ty {
                OperationType::Query => continue,
                OperationType::Mutation => at_root.go(ctx, selection_set, Reach::Root),
                OperationType::Subscription => {
                    at_root.go(ctx, selection_set, Reach::Root);
                    in_subscriptions.go(ctx, selection_set, Reach::All);
                }
            }
        }
    }
}

/// How far a walk goes.
#[derive(Clone, Copy)]
enum Reach {
    /// The fields of the root, which have no such directive at all.
    Root,
    /// All fields. Each such directive has a condition.
    All,
}

/// Goes through operations without recursion, as a chain of fragments can be longer than
/// the stack is deep.
#[derive(Default)]
struct Walk<'a> {
    fragments: HashSet<&'a str>,
    entered: Vec<slice::Iter<'a, Positioned<Selection>>>,
}

impl<'a> Walk<'a> {
    fn go(&mut self, ctx: &mut VisitorContext<'a>, selection_set: &'a SelectionSet, reach: Reach) {
        self.entered.clear();
        self.entered.push(selection_set.items.iter());
        while let Some(items) = self.entered.last_mut() {
            let Some(selection) = items.next() else {
                self.entered.pop();
                continue;
            };
            if ctx.is_stopped() {
                return;
            }
            let directives = selection.node.directives();
            // What may be skipped is left to the request that does not skip it.
            if matches!(reach, Reach::All) && directives.iter().any(|it| may_skip(&it.node)) {
                continue;
            }
            for directive in directives.iter().filter(|it| is_later(&it.node)) {
                let name = &directive.node.name.node;
                let message = match reach {
                    Reach::Root => format!(
                        "\"@{name}\" is not allowed at the root of a mutation or a subscription."
                    ),
                    Reach::All if can_be_off(&directive.node) => continue,
                    Reach::All => format!(
                        "\"@{name}\" in a subscription needs an argument \"if\" that is false or a variable."
                    ),
                };
                ctx.report_error(vec![directive.pos], message);
            }
            let inside = match &selection.node {
                Selection::Field(field) => match reach {
                    Reach::Root => continue,
                    Reach::All => &field.node.selection_set.node,
                },
                Selection::InlineFragment(fragment) => &fragment.node.selection_set.node,
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    let Some(fragment) = ctx.fragment(name) else {
                        continue;
                    };
                    if !self.fragments.insert(name) {
                        continue;
                    }
                    &fragment.node.selection_set.node
                }
            };
            self.entered.push(inside.items.iter());
        }
    }
}

/// Whether it may take away what it is on.
fn may_skip(directive: &Directive) -> bool {
    let kept = match directive.name.node.as_str() {
        "skip" => false,
        "include" => true,
        _ => return false,
    };
    let condition = directive.get_argument("if");
    !matches!(condition.map(|it| &it.node), Some(Value::Boolean(value)) if *value == kept)
}

fn can_be_off(directive: &Directive) -> bool {
    matches!(
        directive.get_argument("if").map(|it| &it.node),
        Some(Value::Boolean(false) | Value::Variable(_))
    )
}

/// Checks that each label is a string that no other has, and that only lists are streamed.
#[derive(Default)]
pub struct IncrementalDirectives<'a> {
    labels: HashSet<&'a str>,
}

impl<'a> Visitor<'a> for IncrementalDirectives<'a> {
    fn enter_directive(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        directive: &'a Positioned<Directive>,
    ) {
        let name = &directive.node.name.node;
        let Some(kind) = LaterDirective::named(name) else {
            return;
        };
        // A value of another type is an error of the argument.
        match directive.node.get_argument("label") {
            Some(label) => match &label.node {
                Value::Variable(_) => ctx.report_error(
                    vec![label.pos],
                    format!("The label of \"@{name}\" must not be a variable."),
                ),
                Value::String(text) if text.len() > ctx.limits.label_bytes => {
                    ctx.append_errors([RuleError {
                        code: ErrorCode::BadUserInput,
                        ..RuleError::new(vec![label.pos], "The label is too long.")
                    }])
                }
                Value::String(text) if !self.labels.insert(text) => {
                    ctx.report_error(vec![label.pos], "The label is there more than once.")
                }
                _ => {}
            },
            None => {}
        }
        if kind == LaterDirective::Stream
            && matches!(ctx.location, __DirectiveLocation::FIELD)
            && let Some(field) = ctx.field
            && !MetaTypeName::create(field.ty()).is_list()
        {
            ctx.report_error(
                vec![directive.pos],
                "\"@stream\" is only allowed on a field that is a list.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;
    use crate::validation::test_harness::validate;

    fn operations() -> IncrementalOperations {
        IncrementalOperations::default()
    }

    fn directives<'a>() -> IncrementalDirectives<'a> {
        IncrementalDirectives::default()
    }

    #[test]
    fn root_of_a_query() {
        expect_passes_rule!(
            operations,
            "{ ... @defer { dog { name } } ...F @defer } fragment F on Query { dog { name } }",
        );
    }

    #[test]
    fn root_of_a_mutation() {
        expect_passes_rule!(operations, "mutation { testInput { ... @defer { id } } }");
        expect_fails_rule!(operations, "mutation { ... @defer { testInput { id } } }");
        // It is not allowed even if it is off.
        expect_fails_rule!(
            operations,
            "mutation { ... @defer(if: false) { testInput { id } } }",
        );
        expect_fails_rule!(operations, "mutation { testInput @stream { id } }");
        expect_fails_rule!(
            operations,
            "mutation { ...A } fragment A on Mutation { ... { ...B } } \
             fragment B on Mutation { ... @defer { testInput { id } } }",
        );
    }

    #[test]
    fn root_of_a_subscription() {
        expect_fails_rule!(
            operations,
            "subscription($on: Boolean!) { ... @defer(if: $on) { values } }",
        );
        expect_fails_rule!(
            operations,
            "subscription($on: Boolean!) { values @stream(if: $on) }",
        );
    }

    #[test]
    fn inside_a_subscription() {
        expect_passes_rule!(
            operations,
            "subscription($on: Boolean!) { values { ... @defer(if: $on) { id } \
             ... @defer(if: false) { id } list @stream(if: $on) } }",
        );
        for condition in ["", "(if: true)", "(if: null)", "(label: \"a\")"] {
            for text in [
                format!("subscription {{ values {{ ... @defer{condition} {{ id }} }} }}"),
                format!("subscription {{ values {{ list @stream{condition} }} }}"),
                format!(
                    "subscription {{ values {{ ...A }} }} \
                     fragment A on Dog {{ list @stream{condition} }}"
                ),
            ] {
                let doc = crate::parser::parse_query(&text).unwrap();
                assert_eq!(validate(&doc, operations).unwrap_err().len(), 1, "{text}");
            }
        }
    }

    #[test]
    fn what_a_subscription_may_skip() {
        expect_passes_rule!(
            operations,
            "subscription($on: Boolean!) { values { a @include(if: $on) { ... @defer { id } } \
             b @skip(if: true) { ... @defer { id } } } }",
        );
        expect_fails_rule!(
            operations,
            "subscription { values { a @include(if: true) { ... @defer { id } } } }",
        );
        expect_fails_rule!(
            operations,
            "subscription { values { a @skip(if: false) { ... @defer { id } } } }",
        );
    }

    /// Each of the fragments spreads the next one twice, and the last one the first.
    #[test]
    fn fragments_are_gone_into_once() {
        const FRAGMENTS: usize = 2_000;
        let mut text = String::new();
        for at in 0..50 {
            write!(text, "subscription S{at} {{ ...F0 }} ").unwrap();
        }
        for at in 0..FRAGMENTS {
            let next = (at + 1) % FRAGMENTS;
            write!(
                text,
                "fragment F{at} on Subscription {{ ...F{next} ...F{next} }} "
            )
            .unwrap();
        }
        text.push_str("fragment Last on Subscription { ... @defer { values } } ");
        text.push_str("subscription Last { ...F0 ...Last ...Last }");
        let doc = crate::parser::parse_query(&text).unwrap();
        // One for the root, and one for the condition.
        assert_eq!(validate(&doc, operations).unwrap_err().len(), 2);
    }

    #[test]
    fn labels() {
        expect_passes_rule!(
            directives,
            "{ dog { ... @defer(label: \"a\") { name } ... @defer(label: \"b\") { name } \
             ... @defer(label: null) { name } ... @defer(label: null) { name } \
             ... @defer { name } } }",
        );
        expect_fails_rule!(
            directives,
            "query($a: String) { dog { ... @defer(label: $a) { name } } }",
        );
        expect_fails_rule!(
            directives,
            "{ dog { ... @defer(label: \"a\") { name } } ...F } \
             fragment F on Query { complicatedArgs { ... @defer(label: \"a\") { __typename } } }",
        );
        expect_fails_rule!(
            directives,
            "{ dog { ... @defer(label: \"a\") { name } } \
             human { relatives @stream(label: \"a\") { name } } }",
        );
    }

    #[test]
    fn only_lists_are_streamed() {
        expect_passes_rule!(directives, "{ human { relatives @stream { name } } }");
        expect_fails_rule!(directives, "{ human @stream { name } }");
        expect_fails_rule!(directives, "{ human { name @stream } }");
        expect_fails_rule!(directives, "{ human { __typename @stream } }");
        // There is another error for a field that does not exist.
        expect_passes_rule!(directives, "{ nothing @stream }");
    }
}
