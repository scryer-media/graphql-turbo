// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! About how many bytes a document takes.
//!
//! What the system adds to an allocation is not counted, and a name that is
//! shared is counted at every place.

use graphql_turbo_value::{ConstValue, Name, Node, Seen, Value};

use super::KnownDocument;
use crate::{
    Positioned, Request,
    hash::IndexMap,
    parser::types::{
        BaseType, Directive, DocumentOperations, ExecutableDocument, FragmentDefinition,
        OperationDefinition, Selection, SelectionSet, Shared, Type,
    },
};

/// The two counts of an `Arc`.
const COUNTS: usize = 2 * size_of::<usize>();

/// How many bytes a document takes for one of its text, at most. Only a parser knows it
/// exactly.
const PER_QUERY_BYTE: usize = 40;

pub(super) fn document(document: &ExecutableDocument) -> usize {
    let operations = match &document.operations {
        DocumentOperations::Single(found) => operation(&found.node),
        DocumentOperations::Multiple(operations) => {
            map(operations)
                + operations
                    .iter()
                    .map(|(key, found)| name(key) + operation(&found.node))
                    .sum::<usize>()
        }
    };
    let fragments: usize = document
        .fragments
        .iter()
        .map(|(key, fragment)| {
            let FragmentDefinition {
                description,
                type_condition,
                directives: on_it,
                selection_set,
            } = &fragment.node;
            name(key)
                + text(description)
                + name(&type_condition.node.on.node)
                + directives(on_it)
                + selections(&selection_set.node)
        })
        .sum();
    COUNTS + size_of::<ExecutableDocument>() + operations + map(&document.fragments) + fragments
}

/// What a map takes beside what its keys and values point to.
pub(super) fn map<K, V>(map: &IndexMap<K, V>) -> usize {
    map_of::<K, V>(map.capacity())
}

/// The same for a map with room for so many.
const fn map_of<K, V>(entries: usize) -> usize {
    // An entry has its hash next to it, and its number in a table that is at
    // most half full right after it grew.
    entries * (size_of::<(usize, K, V)>() + 2 * size_of::<usize>())
}

/// The description of a part.
fn text(description: &Option<Positioned<String>>) -> usize {
    description.as_ref().map_or(0, |text| text.node.capacity())
}

fn operation(operation: &OperationDefinition) -> usize {
    let variables: usize = operation
        .variable_definitions
        .iter()
        .map(|definition| {
            let definition = &definition.node;
            name(&definition.name.node)
                + text(&definition.description)
                + of_type(&definition.var_type.node)
                + directives(&definition.directives)
                + definition
                    .default_value
                    .as_ref()
                    .map_or(0, |default| const_value(&default.node))
        })
        .sum();
    size_of_val(operation.variable_definitions.as_slice())
        + variables
        + text(&operation.description)
        + directives(&operation.directives)
        + selections(&operation.selection_set.node)
}

fn selections(selection_set: &SelectionSet) -> usize {
    let items = &selection_set.items;
    let inside: usize = items
        .iter()
        .map(|selection| match &selection.node {
            Selection::Field(field) => {
                let field = &field.node;
                field.alias.as_ref().map_or(0, |alias| name(&alias.node))
                    + name(&field.name.node)
                    + arguments(&field.arguments)
                    + directives(&field.directives)
                    + selections(&field.selection_set.node)
            }
            Selection::FragmentSpread(spread) => {
                name(&spread.node.fragment_name.node) + directives(&spread.node.directives)
            }
            Selection::InlineFragment(fragment) => {
                let fragment = &fragment.node;
                fragment
                    .type_condition
                    .as_ref()
                    .map_or(0, |condition| name(&condition.node.on.node))
                    + directives(&fragment.directives)
                    + selections(&fragment.selection_set.node)
            }
        })
        .sum();
    list(items) + inside
}

fn directives(directives: &Shared<Positioned<Directive>>) -> usize {
    let inside: usize = directives
        .iter()
        .map(|directive| name(&directive.node.name.node) + arguments(&directive.node.arguments))
        .sum();
    list(directives) + inside
}

fn arguments(arguments: &Shared<(Positioned<Name>, Positioned<Value>)>) -> usize {
    let inside: usize = arguments
        .iter()
        .map(|(key, argument)| name(&key.node) + value(&argument.node))
        .sum();
    list(arguments) + inside
}

fn list<T>(items: &[T]) -> usize {
    if items.is_empty() {
        0
    } else {
        COUNTS + size_of_val(items)
    }
}

fn name(name: &Name) -> usize {
    name_of(name.len())
}

/// The same for one of this length.
const fn name_of(len: usize) -> usize {
    COUNTS + len.next_multiple_of(size_of::<usize>())
}

fn of_type(of: &Type) -> usize {
    match &of.base {
        BaseType::Named(base) => name(base),
        BaseType::List(inner) => size_of::<Type>() + of_type(inner),
    }
}

fn value(of: &Value) -> usize {
    match of {
        Value::Null | Value::Number(_) | Value::Boolean(_) => 0,
        Value::Variable(of) | Value::Enum(of) => name(of),
        Value::String(text) => text.capacity(),
        Value::Binary(bytes) => bytes.len(),
        Value::List(items) => {
            items.capacity() * size_of::<Value>() + items.iter().map(value).sum::<usize>()
        }
        Value::Object(fields) => {
            map(fields)
                + fields
                    .iter()
                    .map(|(key, field)| name(key) + value(field))
                    .sum::<usize>()
        }
    }
}

/// What a document takes at most whose text has this length.
pub(crate) fn of_text(query_len: usize) -> usize {
    query_len.saturating_mul(PER_QUERY_BYTE)
}

/// What a client makes a request hold as long as it runs, without its files.
#[derive(Clone, Copy)]
pub(crate) struct RequestSize {
    /// The document, which others with the same text may hold with it.
    pub(crate) document: usize,
    /// What it has for itself.
    pub(crate) own: usize,
}

impl RequestSize {
    pub(crate) fn all(self) -> usize {
        self.document.saturating_add(self.own)
    }
}

pub(crate) fn request(request: &Request) -> RequestSize {
    let variables = request.variables.entries();
    let extensions = request.extensions.iter();
    let name_of_operation = request.operation_name.as_ref().map_or(0, String::capacity);
    let own = name_of_operation
        + variables
            .map(|(key, held)| size_of::<(Name, ConstValue)>() + name_of(key.len()) + node(held))
            .sum::<usize>()
        + extensions
            .map(|(key, held)| size_of::<(String, ConstValue)>() + key.len() + const_value(held))
            .sum::<usize>();
    let query = &request.query;
    let document = if query.is_empty() {
        0
    } else {
        // Subscriptions find it by a copy of the text.
        of_text(query.capacity())
            .saturating_add(query.len())
            .saturating_add(size_of::<KnownDocument>() + size_of::<ExecutableDocument>())
    };
    RequestSize { document, own }
}

/// The value of a variable. It counts as the [`ConstValue`] that it stands for if it is none:
/// it takes no more, and how it was read makes no difference to what a client may send.
fn node(of: Node<'_>) -> usize {
    if let Some(value) = of.as_value() {
        return const_value(value);
    }
    match of.seen() {
        Seen::Null | Seen::Number(_) | Seen::Boolean(_) | Seen::Opaque => 0,
        Seen::Enum(of) => name_of(of.len()),
        Seen::String(text) => text.len(),
        Seen::List => {
            let items = of.items();
            items.len() * size_of::<ConstValue>() + items.map(node).sum::<usize>()
        }
        Seen::Object => {
            map_of::<Name, ConstValue>(of.len_of_fields())
                + of.fields()
                    .map(|(key, field)| name_of(key.len()) + node(field))
                    .sum::<usize>()
        }
    }
}

fn const_value(of: &ConstValue) -> usize {
    match of {
        ConstValue::Null | ConstValue::Number(_) | ConstValue::Boolean(_) => 0,
        ConstValue::Enum(of) => name(of),
        ConstValue::String(text) => text.capacity(),
        ConstValue::Binary(bytes) => bytes.len(),
        ConstValue::List(items) => {
            items.capacity() * size_of::<ConstValue>()
                + items.iter().map(const_value).sum::<usize>()
        }
        ConstValue::Object(fields) => {
            map(fields)
                + fields
                    .iter()
                    .map(|(key, field)| name(key) + const_value(field))
                    .sum::<usize>()
        }
        // A query has none of it.
        ConstValue::Rendered(_) => 0,
    }
}
