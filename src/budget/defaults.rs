// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the defaults of arguments count for.
//!
//! A default is made anew for each field that leaves its argument out, so it takes as much as
//! a value that the request gives. Hardly any schema has one that counts for more than a
//! single value, and only those are here.

use graphql_turbo_parser::parse_const_value;

use super::weight::{text_weight, weight};
use crate::{
    hash::{HashMap, IndexMap},
    registry::{MetaInputValue, Registry, Text},
};

/// The arguments with such a default, and how much each counts for.
type Heavy = Vec<(Box<str>, usize)>;

/// Those of a schema, by the name of what has the arguments.
#[derive(Default)]
pub(crate) struct Defaults {
    /// The type of an object is not known where an argument is read. So fields of one name
    /// are taken together, and the largest default of an argument counts for all of them.
    fields: HashMap<Box<str>, Heavy>,
    directives: HashMap<Box<str>, Heavy>,
}

impl Defaults {
    pub(crate) fn of(registry: &Registry) -> Self {
        let mut all = Self::default();
        for ty in registry.types.values() {
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                add(&mut all.fields, field.name(), field.args());
            }
        }
        for directive in registry.directives.values() {
            add(&mut all.directives, &directive.name, &directive.args);
        }
        all
    }

    /// How much the default of an argument of a field counts for, if that is a lot.
    #[inline]
    pub(crate) fn of_field(&self, field: &str, argument: &str) -> Option<usize> {
        find(&self.fields, field, argument)
    }

    /// The same for an argument of a directive.
    #[inline]
    pub(crate) fn of_directive(&self, directive: &str, argument: &str) -> Option<usize> {
        find(&self.directives, directive, argument)
    }
}

#[inline]
fn find(all: &HashMap<Box<str>, Heavy>, name: &str, argument: &str) -> Option<usize> {
    if all.is_empty() {
        return None;
    }
    let mut heavy = all.get(name)?.iter();
    let (_, weight) = heavy.find(|(name, _)| **name == *argument)?;
    Some(*weight)
}

fn add(all: &mut HashMap<Box<str>, Heavy>, name: &str, arguments: &IndexMap<Text, MetaInputValue>) {
    for argument in arguments.values() {
        let weight = argument.default_value().map_or(0, weight_of_default);
        if weight <= 1 {
            continue;
        }
        let heavy = all.entry(name.into()).or_default();
        match heavy
            .iter_mut()
            .find(|(name, _)| **name == *argument.name())
        {
            Some((_, most)) => *most = weight.max(*most),
            None => heavy.push((argument.name().into(), weight)),
        }
    }
}

/// `text` is the default as GraphQL.
fn weight_of_default(text: &str) -> usize {
    if !text.starts_with(['[', '{']) {
        return text_weight(text);
    }
    // The schema is not finished with one that is no value.
    parse_const_value(text).map_or_else(|_| text_weight(text), |value| weight(&value))
}
