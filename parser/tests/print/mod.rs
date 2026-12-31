// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Prints documents on one line, every node with its position after an `@`, as
//! in `a@1:2`.
#![allow(dead_code)]

use std::fmt::Display;

use graphql_turbo_parser::{Positioned, types::*};

fn at<T: Display>(node: &Positioned<T>) -> String {
    format!("{}@{}", node.node, node.pos)
}

/// Joins what is not empty with spaces.
fn join(parts: impl IntoIterator<Item = String>) -> String {
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" ")
}

/// Puts brackets around what is not empty.
fn list(open: &str, close: &str, parts: impl IntoIterator<Item = String>) -> String {
    let parts = join(parts);
    match parts.is_empty() {
        true => parts,
        false => format!("{open}{parts}{close}"),
    }
}

fn description(description: &Option<Positioned<String>>) -> String {
    let print = |text: &Positioned<String>| format!("{:?}@{}", text.node, text.pos);
    description.as_ref().map(print).unwrap_or_default()
}

fn directives(directives: &[Positioned<Directive>]) -> String {
    join(directives.iter().map(|directive| {
        let arguments = arguments(&directive.node.arguments);
        format!("directive@{} {}", directive.pos, at(&directive.node.name)) + &arguments
    }))
}

fn const_directives(directives: &[Positioned<ConstDirective>]) -> String {
    join(directives.iter().map(|directive| {
        let arguments = arguments(&directive.node.arguments);
        format!("directive@{} {}", directive.pos, at(&directive.node.name)) + &arguments
    }))
}

fn arguments<N: Display, V: Display>(arguments: &[(Positioned<N>, Positioned<V>)]) -> String {
    let print = |(name, value): &(_, _)| format!("{}:{}", at(name), at(value));
    list("(", ")", arguments.iter().map(print))
}

/// Prints the operations and then the fragments, both in their order.
pub fn executable(document: &ExecutableDocument) -> String {
    let operations = document.operations.iter().map(|(name, operation)| {
        let node = &operation.node;
        join([
            format!("{}@{}", node.ty, operation.pos),
            name.map(ToString::to_string).unwrap_or_default(),
            list("(", ")", node.variable_definitions.iter().map(variable)),
            directives(&node.directives),
            selection_set(&node.selection_set),
        ])
    });
    let fragments = document.fragments.iter().map(|(name, fragment)| {
        let node = &fragment.node;
        join([
            format!("fragment@{} {name}", fragment.pos),
            type_condition(&node.type_condition),
            directives(&node.directives),
            selection_set(&node.selection_set),
        ])
    });
    join(operations.chain(fragments))
}

fn variable(variable: &Positioned<VariableDefinition>) -> String {
    let node = &variable.node;
    join([
        format!("variable@{}", variable.pos),
        format!("{}:{}", at(&node.name), at(&node.var_type)),
        node.default_value
            .as_ref()
            .map(|value| format!("={}", at(value)))
            .unwrap_or_default(),
        directives(&node.directives),
    ])
}

fn type_condition(condition: &Positioned<TypeCondition>) -> String {
    format!("on@{} {}", condition.pos, at(&condition.node.on))
}

fn selection_set(set: &Positioned<SelectionSet>) -> String {
    let items = join(set.node.items.iter().map(selection));
    match (set.node.is_given(), items.is_empty()) {
        // The one of a field that has none.
        (false, _) => {
            assert_eq!(set.pos, Default::default());
            assert!(items.is_empty());
            items
        }
        (true, true) => format!("{{@{}}}", set.pos),
        (true, false) => format!("{{@{} {items}}}", set.pos),
    }
}

fn selection(selection: &Positioned<Selection>) -> String {
    let (pos, parts) = match &selection.node {
        Selection::Field(field) => {
            let node = &field.node;
            let alias = node.alias.as_ref().map(|alias| at(alias) + ":");
            let name = alias.unwrap_or_default() + &at(&node.name) + &arguments(&node.arguments);
            let parts = [
                "field".into(),
                name,
                directives(&node.directives),
                selection_set(&node.selection_set),
            ];
            (field.pos, parts)
        }
        Selection::FragmentSpread(spread) => {
            let node = &spread.node;
            let parts = [
                "spread".into(),
                at(&node.fragment_name),
                directives(&node.directives),
                String::new(),
            ];
            (spread.pos, parts)
        }
        Selection::InlineFragment(fragment) => {
            let node = &fragment.node;
            let parts = [
                "inline".into(),
                node.type_condition
                    .as_ref()
                    .map(type_condition)
                    .unwrap_or_default(),
                directives(&node.directives),
                selection_set(&node.selection_set),
            ];
            (fragment.pos, parts)
        }
    };
    assert_eq!(selection.pos, pos);
    let [kind, rest @ ..] = parts;
    join([format!("{kind}@{pos}")].into_iter().chain(rest))
}

pub fn service(document: &ServiceDocument) -> String {
    join(document.definitions.iter().map(|definition| {
        let extend = |extend: bool| if extend { "extend " } else { "" };
        match definition {
            TypeSystemDefinition::Schema(schema) => {
                let node = &schema.node;
                let root = |name: &str, root: &Option<Positioned<_>>| {
                    let print = |root| format!("{name}:{}", at(root));
                    root.as_ref().map(print).unwrap_or_default()
                };
                join([
                    format!("{}schema@{}", extend(node.extend), schema.pos),
                    description(&node.description),
                    const_directives(&node.directives),
                    root("query", &node.query),
                    root("mutation", &node.mutation),
                    root("subscription", &node.subscription),
                ])
            }
            TypeSystemDefinition::Type(ty) => {
                let node = &ty.node;
                let names = |sign: &str, names: &[Positioned<_>]| {
                    join(names.iter().map(|name| format!("{sign}{}", at(name))))
                };
                let (kind, implements, body) = match &node.kind {
                    TypeKind::Scalar => ("scalar", String::new(), String::new()),
                    TypeKind::Object(ty) => (
                        "type",
                        names("&", &ty.implements),
                        list("{", "}", ty.fields.iter().map(field)),
                    ),
                    TypeKind::Interface(ty) => (
                        "interface",
                        names("&", &ty.implements),
                        list("{", "}", ty.fields.iter().map(field)),
                    ),
                    TypeKind::Union(ty) => ("union", String::new(), names("|", &ty.members)),
                    TypeKind::Enum(ty) => (
                        "enum",
                        String::new(),
                        list("{", "}", ty.values.iter().map(enum_value)),
                    ),
                    TypeKind::InputObject(ty) => (
                        "input",
                        String::new(),
                        list("{", "}", ty.fields.iter().map(input_value)),
                    ),
                };
                join([
                    format!("{}{kind}@{}", extend(node.extend), ty.pos),
                    description(&node.description),
                    at(&node.name),
                    implements,
                    const_directives(&node.directives),
                    body,
                ])
            }
            TypeSystemDefinition::Directive(directive) => {
                let node = &directive.node;
                let location =
                    |location: &Positioned<_>| format!("|{:?}@{}", location.node, location.pos);
                join([
                    format!("{}directive@{}", extend(node.extend), directive.pos),
                    description(&node.description),
                    at(&node.name),
                    list("(", ")", node.arguments.iter().map(input_value)),
                    const_directives(&node.directives),
                    if node.is_repeatable { "repeatable" } else { "" }.into(),
                    join(node.locations.iter().map(location)),
                ])
            }
        }
    }))
}

fn field(field: &Positioned<FieldDefinition>) -> String {
    let node = &field.node;
    join([
        format!("field@{}", field.pos),
        description(&node.description),
        at(&node.name),
        list("(", ")", node.arguments.iter().map(input_value)),
        format!(":{}", at(&node.ty)),
        const_directives(&node.directives),
    ])
}

fn enum_value(value: &Positioned<EnumValueDefinition>) -> String {
    let node = &value.node;
    join([
        format!("value@{}", value.pos),
        description(&node.description),
        at(&node.value),
        const_directives(&node.directives),
    ])
}

fn input_value(value: &Positioned<InputValueDefinition>) -> String {
    let node = &value.node;
    join([
        format!("input@{}", value.pos),
        description(&node.description),
        at(&node.name),
        format!(":{}", at(&node.ty)),
        node.default_value
            .as_ref()
            .map(|value| format!("={}", at(value)))
            .unwrap_or_default(),
        const_directives(&node.directives),
    ])
}
