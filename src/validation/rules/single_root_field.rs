// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::slice;

use crate::hash::{HashMap, HashSet};
use crate::{
    Name, Pos, Positioned,
    budget::Walked,
    parser::types::{
        Directive, FragmentDefinition, OperationDefinition, OperationType, Selection, SelectionSet,
    },
    validation::visitor::{Visitor, VisitorContext},
};

/// Checks that a subscription has one field, whose stream it is.
///
/// The [specification](https://spec.graphql.org/September2025/#sec-Single-Root-Field)
/// does not let variables decide which one it is either.
///
/// Many subscriptions can lead to the same fragments. What is in a fragment is
/// found out once, and a subscription goes into one only if it may have an error
/// there. How much is gone through for such errors has a limit.
#[derive(Default)]
pub struct SingleRootField<'a> {
    fragments: HashMap<&'a str, Content<'a>>,
    /// How many selections of fragments were gone through for operations.
    walked: Walked,
    /// The most of them for one operation, which the document has at least.
    most: usize,
    /// How many selections were looked at, for any reason.
    #[cfg(test)]
    visited: usize,
}

/// What a fragment has at the root, with the fragments that it spreads.
#[derive(Copy, Clone)]
enum Content<'a> {
    /// No selections but fragments without any.
    Nothing,
    /// Fields with this response key only, or none but those that start with `__`, and
    /// nothing that is refused on its own.
    Same(Option<&'a str>),
    /// Anything else, or not known yet. A fragment that spreads itself stays so.
    Other,
}

impl<'a> Content<'a> {
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Content::Nothing, content) | (content, Content::Nothing) => content,
            (Content::Same(None), content) | (content, Content::Same(None)) => content,
            (Content::Same(Some(key)), Content::Same(Some(other))) if key == other => self,
            _ => Content::Other,
        }
    }
}

/// The selection sets that are entered, and what is left of them.
type Entered<'a> = Vec<slice::Iter<'a, Positioned<Selection>>>;

/// A fragment that is being looked at.
struct Open<'a> {
    name: &'a str,
    entered: Entered<'a>,
    content: Content<'a>,
}

impl<'a> Open<'a> {
    fn new(name: &'a str, fragment: &'a Positioned<FragmentDefinition>) -> Self {
        Self {
            name,
            entered: vec![fragment.node.selection_set.node.items.iter()],
            content: Content::Nothing,
        }
    }
}

impl<'a> Visitor<'a> for SingleRootField<'a> {
    fn enter_operation_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: Option<&'a Name>,
        operation_definition: &'a Positioned<OperationDefinition>,
    ) {
        if operation_definition.node.ty != OperationType::Subscription {
            return;
        }
        // The only place that goes through an operation.
        if ctx
            .reached
            .go_on(&self.walked, self.most, &ctx.limits)
            .is_none()
        {
            return;
        }
        let before = self.walked.steps();
        let selection_set = &operation_definition.node.selection_set.node;
        self.check(ctx, name, selection_set, operation_definition.pos);
        self.most = self.most.max(self.walked.steps() - before);
    }
}

impl<'a> SingleRootField<'a> {
    fn check(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: Option<&'a Name>,
        selection_set: &'a SelectionSet,
        pos: Pos,
    ) {
        let mut response_key = None;
        let mut selects_nothing = true;
        // Those that were gone into.
        let mut fragments = HashSet::default();
        let mut entered: Entered<'a> = vec![selection_set.items.iter()];
        while let Some(items) = entered.last_mut() {
            let Some(selection) = items.next() else {
                entered.pop();
                continue;
            };
            if ctx.is_stopped() {
                return;
            }
            let directives = selection.node.directives();
            if !fragments.is_empty() {
                self.walked.add(1 + directives.len());
            }
            #[cfg(test)]
            {
                self.visited += 1;
            }
            check_directives(ctx, directives);
            match &selection.node {
                // `__typename` is refused by the visit of the fields.
                Selection::Field(field) if field.node.name.node.starts_with("__") => {
                    selects_nothing = false;
                }
                Selection::Field(field) => {
                    selects_nothing = false;
                    let key = field.node.response_key().node.as_str();
                    if *response_key.get_or_insert(key) != key {
                        ctx.report_error(
                            vec![field.pos],
                            match name {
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
                    entered.push(fragment.node.selection_set.node.items.iter());
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    let Some(fragment) = ctx.fragment(name) else {
                        selects_nothing = false;
                        continue;
                    };
                    let content = self.content(ctx, name, fragment);
                    selects_nothing &= matches!(content, Content::Nothing);
                    let is_fine = match content {
                        Content::Nothing => true,
                        Content::Same(None) => true,
                        Content::Same(Some(key)) => *response_key.get_or_insert(key) == key,
                        Content::Other => false,
                    };
                    if !is_fine && fragments.insert(name) {
                        entered.push(fragment.node.selection_set.node.items.iter());
                    }
                }
            }
        }
        if selects_nothing {
            let message = match name {
                Some(name) => {
                    let name = crate::echo(name);
                    format!("Subscription \"{name}\" must select one root field.")
                }
                None => "An anonymous subscription must select one root field.".to_owned(),
            };
            ctx.report_error(vec![pos], message);
        }
    }

    /// Looks at a fragment, and at those that it leads to, unless that was done
    /// before. This does not recurse: a document can have a chain of fragments that
    /// is longer than the stack is deep.
    fn content(
        &mut self,
        ctx: &VisitorContext<'a>,
        name: &'a str,
        fragment: &'a Positioned<FragmentDefinition>,
    ) -> Content<'a> {
        if let Some(content) = self.fragments.get(name) {
            return *content;
        }
        self.fragments.insert(name, Content::Other);
        let mut open = vec![Open::new(name, fragment)];
        let mut last = Content::Other;
        while let Some(current) = open.last_mut() {
            // Nothing else in it changes what it is.
            if matches!(current.content, Content::Other) {
                current.entered.clear();
            }
            let Some(items) = current.entered.last_mut() else {
                last = current.content;
                self.fragments.insert(current.name, last);
                open.pop();
                if let Some(parent) = open.last_mut() {
                    parent.content = parent.content.and(last);
                }
                continue;
            };
            let Some(selection) = items.next() else {
                current.entered.pop();
                continue;
            };
            #[cfg(test)]
            {
                self.visited += 1;
            }
            if selection.node.directives().iter().any(is_condition) {
                current.content = Content::Other;
                continue;
            }
            match &selection.node {
                Selection::Field(field) if field.node.name.node.starts_with("__") => {
                    current.content = current.content.and(Content::Same(None));
                }
                Selection::Field(field) => {
                    let key = field.node.response_key().node.as_str();
                    current.content = current.content.and(Content::Same(Some(key)));
                }
                Selection::InlineFragment(fragment) => {
                    current
                        .entered
                        .push(fragment.node.selection_set.node.items.iter());
                }
                Selection::FragmentSpread(spread) => {
                    let name = spread.node.fragment_name.node.as_str();
                    let Some(fragment) = ctx.fragment(name) else {
                        current.content = current.content.and(Content::Same(None));
                        continue;
                    };
                    match self.fragments.get(name) {
                        Some(content) => current.content = current.content.and(*content),
                        None => {
                            self.fragments.insert(name, Content::Other);
                            open.push(Open::new(name, fragment));
                        }
                    }
                }
            }
        }
        last
    }
}

fn is_condition(directive: &Positioned<Directive>) -> bool {
    matches!(directive.node.name.node.as_str(), "skip" | "include")
}

fn check_directives(ctx: &mut VisitorContext<'_>, directives: &[Positioned<Directive>]) {
    for directive in directives {
        if is_condition(directive) {
            let name = &directive.node.name.node;
            ctx.report_error(
                vec![directive.pos],
                format!("\"@{name}\" is not allowed on the root field of a subscription."),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::stream::{self, Stream};

    use super::*;
    use crate::{
        EmptyMutation, Object, Schema, Subscription, ValidationMode,
        parser::{ItemBudget, MAX_NESTED_SELECTIONS, parse_query_within},
    };

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Events;

    #[Subscription(internal)]
    impl Events {
        async fn never(&self) -> impl Stream<Item = i32> {
            stream::pending()
        }

        async fn other(&self) -> impl Stream<Item = i32> {
            stream::pending()
        }
    }

    struct Outcome {
        errors: Vec<String>,
        visited: usize,
        is_exhausted: bool,
    }

    fn validate(query: &str, max_errors: usize) -> Outcome {
        let schema = Schema::new(Query, EmptyMutation, Events).unwrap();
        let mut items = ItemBudget::new(1_000_000);
        let document = parse_query_within(query, &mut items, MAX_NESTED_SELECTIONS).unwrap();
        let mut ctx = VisitorContext::new(&schema.0.env.registry, &document, None, None);
        ctx.limits.errors = max_errors;
        let mut rule = SingleRootField::default();
        crate::validation::visitor::visit(&mut rule, &mut ctx, &document);
        let errors = ctx.errors.iter().map(|err| {
            let pos = err.locations[0];
            format!("{}:{} {}", pos.line, pos.column, err.message)
        });
        Outcome {
            errors: errors.collect(),
            visited: rule.visited,
            is_exhausted: ctx.reached.is_exhausted(),
        }
    }

    fn subscriptions(count: usize, selections: &str) -> String {
        (0..count)
            .map(|n| format!("subscription S{n} {{ {selections} }} "))
            .collect()
    }

    #[test]
    fn a_fragment_is_gone_through_once_for_all_operations() {
        let query = format!(
            "query Q {{ value }} fragment F on Events {{ {} }} {}",
            "never ".repeat(50_000),
            subscriptions(20_000, "...F")
        );
        let outcome = validate(&query, 100);
        assert_eq!(outcome.errors, [""; 0]);
        assert!(!outcome.is_exhausted);
        // The fields of the fragment, and the spread of each operation.
        assert_eq!(outcome.visited, 50_000 + 20_000);
    }

    #[test]
    fn a_chain_of_fragments_is_gone_through_once_for_all_operations() {
        let chain: String = (0..20_000)
            .map(|n| format!("fragment F{n} on Events {{ ...F{} }} ", n + 1))
            .collect();
        let query = format!(
            "{chain} fragment F20000 on Events {{ never }} {}",
            subscriptions(5000, "...F0")
        );
        let outcome = validate(&query, 100);
        assert_eq!(outcome.errors, [""; 0]);
        assert_eq!(outcome.visited, 20_000 + 1 + 5000);
    }

    #[test]
    fn what_is_gone_through_for_errors_has_a_limit() {
        // Each has one error, at the end of the fragment, and all are kept.
        let query = format!(
            "fragment F on Events {{ {} other }} {}",
            "never ".repeat(50_000),
            subscriptions(20_000, "...F")
        );
        let outcome = validate(&query, usize::MAX);
        assert!(outcome.is_exhausted);
        // 1,000,000 and eight times the fragment is the limit, which the 28th
        // operation is the first to go over. The fragment is looked at once more.
        assert_eq!(outcome.visited, 50_001 + 28 * 50_002);

        // The same if they end in themselves.
        let query = format!(
            "fragment F on Events {{ {} ...F }} {}",
            "never ".repeat(50_000),
            subscriptions(20_000, "...F")
        );
        let outcome = validate(&query, 100);
        assert!(outcome.is_exhausted);
        assert_eq!(outcome.visited, 50_001 + 28 * 50_002);
    }

    #[tokio::test]
    async fn too_much_is_refused_in_both_modes() {
        let query = format!(
            "query Q {{ value }} fragment F on Events {{ {} other }} {}",
            "never ".repeat(50_000),
            subscriptions(100, "...F")
        );
        for mode in [ValidationMode::Strict, ValidationMode::Fast] {
            let schema = Schema::build(Query, EmptyMutation, Events)
                .validation_mode(mode)
                .limit_document_items(100_000)
                .finish()
                .unwrap();
            let request = crate::Request::new(query.as_str()).operation_name("Q");
            let errors = schema.execute(request).await.errors;
            let messages: Vec<_> = errors.iter().map(|err| err.message.as_str()).collect();
            assert_eq!(messages, ["Too many operations use the same fragments."]);
        }
    }

    #[test]
    fn a_subscription_without_a_field() {
        const NONE: &str = "Subscription \"A\" must select one root field.";
        for (query, expected) in [
            (
                "subscription {}",
                vec!["1:1 An anonymous subscription must select one root field.".to_owned()],
            ),
            ("subscription A { ... {} }", vec![format!("1:1 {NONE}")]),
            (
                "subscription A { ...F ...G } fragment F on Events {}
                 fragment G on Events { ... on Events { ...F } }",
                vec![format!("1:1 {NONE}")],
            ),
            (
                "subscription A { ...F never } fragment F on Events {}",
                vec![],
            ),
            // It is something else that refuses these.
            (
                "subscription A { __typename }",
                vec!["1:18 Unknown field \"__typename\" on type \"Events\".".to_owned()],
            ),
            (
                "subscription A { ...F } fragment F on Events { __typename }",
                vec!["1:48 Unknown field \"__typename\" on type \"Events\".".to_owned()],
            ),
            ("subscription A { ...None }", vec![]),
        ] {
            assert_eq!(validate(query, 100).errors, expected, "{query}");
        }
    }

    #[test]
    fn operations_that_share_a_fragment() {
        const A: &str = "Subscription \"A\" must select only one root field.";
        const B: &str = "Subscription \"B\" must select only one root field.";
        const SKIP: &str = "\"@skip\" is not allowed on the root field of a subscription.";
        for (query, expected) in [
            (
                "subscription A { ...F } subscription B { never ...F ...F }
                 fragment F on Events { never ... on Events { never } }",
                vec![],
            ),
            // The key is what counts.
            (
                "subscription A { ...F } subscription B { a: never ...F }
                 fragment F on Events { a: other }",
                vec![],
            ),
            (
                "subscription A { ...F } subscription B { ...F }
                 fragment F on Events { never other }",
                vec![format!("2:47 {A}"), format!("2:47 {B}")],
            ),
            // One that is fine by itself, after another field.
            (
                "subscription A { ...F } subscription B { other ...F ...F }
                 fragment F on Events { ...G } fragment G on Events { never }",
                vec![format!("2:71 {B}")],
            ),
            // The one that is spread first has the field.
            (
                "subscription A { ...F ...G } subscription B { ...G ...F }
                 fragment F on Events { never }
                 fragment G on Events { other }",
                vec![format!("3:41 {A}"), format!("2:41 {B}")],
            ),
            (
                "subscription A { ...F } subscription B { ...F }
                 fragment F on Events { never @skip(if: false) }",
                vec![format!("2:47 {SKIP}"), format!("2:47 {SKIP}")],
            ),
            (
                "subscription A { ...F } subscription B { ...F }
                 fragment F on Events { ...G @skip(if: false) } fragment G on Events { never }",
                vec![format!("2:46 {SKIP}"), format!("2:46 {SKIP}")],
            ),
            // They spread each other, and one has another field.
            (
                "subscription A { ...F } subscription B { ...G }
                 fragment F on Events { never ...G }
                 fragment G on Events { other ...F }",
                vec![format!("3:41 {A}"), format!("2:41 {B}")],
            ),
            // There is no such fragment, which another rule finds.
            ("subscription A { never ...F }", vec![]),
        ] {
            assert_eq!(validate(query, 100).errors, expected, "{query}");
        }
    }
}
