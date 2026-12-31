// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The directives of Apollo Federation that few types, fields and arguments have. They are
//! in one list and not in a part each, so that what has none of them pays for none.

use std::{borrow::Cow, fmt::Write};

use super::{Text, export_sdl::escape_string};

/// A version of the [federation directives](https://www.apollographql.com/docs/graphos/reference/federation/versions)
/// that the SDL for federation can link.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FederationVersion {
    /// The version that a schema has if it uses nothing newer
    V2_5,
    /// Has `@policy`
    V2_6,
    /// Has the `label` of `@override`
    V2_7,
    /// Has `@context` and `@fromContext`
    V2_8,
    /// Has `@cost` and `@listSize`
    V2_9,
    /// For connectors
    V2_10,
    /// For connectors
    V2_11,
    /// Has `@cacheTag`
    V2_12,
    /// For connectors
    V2_13,
    /// Refuses names of `@link` that are in conflict
    V2_14,
    /// Composes in another way
    V2_15,
}

impl FederationVersion {
    /// As in the URL of the specification.
    pub(super) fn number(self) -> &'static str {
        match self {
            Self::V2_5 => "2.5",
            Self::V2_6 => "2.6",
            Self::V2_7 => "2.7",
            Self::V2_8 => "2.8",
            Self::V2_9 => "2.9",
            Self::V2_10 => "2.10",
            Self::V2_11 => "2.11",
            Self::V2_12 => "2.12",
            Self::V2_13 => "2.13",
            Self::V2_14 => "2.14",
            Self::V2_15 => "2.15",
        }
    }
}

/// A list that the macros write as a constant, and that a dynamic schema owns.
pub(crate) type List<T> = Cow<'static, [T]>;

/// One of the directives, as the macros and the dynamic schemas say it.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FederationDirective {
    Authenticated,
    /// Sets of policies, each with spaces between them.
    Policy(Cow<'static, [Text]>),
    /// The `label` of the `@override` of the field.
    OverrideLabel(Text),
    Cost(i32),
    ListSize {
        assumed_size: Option<i32>,
        slicing_arguments: Cow<'static, [Text]>,
        sized_fields: Cow<'static, [Text]>,
        require_one_slicing_argument: Option<bool>,
    },
    CacheTag(Text),
    Context(Text),
    FromContext(Text),
}

impl FederationDirective {
    /// The version that has it.
    pub(super) fn version(&self) -> FederationVersion {
        match self {
            Self::Authenticated => FederationVersion::V2_5,
            Self::Policy(_) => FederationVersion::V2_6,
            Self::OverrideLabel(_) => FederationVersion::V2_7,
            Self::Context(_) | Self::FromContext(_) => FederationVersion::V2_8,
            Self::Cost(_) | Self::ListSize { .. } => FederationVersion::V2_9,
            Self::CacheTag(_) => FederationVersion::V2_12,
        }
    }

    /// The name to import. `@override` is always imported.
    pub(super) fn import(&self) -> Option<&'static str> {
        Some(match self {
            Self::Authenticated => "authenticated",
            Self::Policy(_) => "policy",
            Self::OverrideLabel(_) => return None,
            Self::Cost(_) => "cost",
            Self::ListSize { .. } => "listSize",
            Self::CacheTag(_) => "cacheTag",
            Self::Context(_) => "context",
            Self::FromContext(_) => "fromContext",
        })
    }

    /// Whether there can be several on one type or field.
    #[cfg(feature = "dynamic-schema")]
    fn repeats(&self) -> bool {
        matches!(self, Self::CacheTag(_) | Self::Context(_))
    }

    /// Adds it to those of a type, a field or an argument. It replaces one of the same name
    /// if there can be only one.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn add_to(self, all: &mut Vec<Self>) {
        let kind = std::mem::discriminant(&self);
        match all
            .iter_mut()
            .find(|it| std::mem::discriminant(*it) == kind)
        {
            Some(before) if !self.repeats() => *before = self,
            _ => all.push(self),
        }
    }

    fn write(&self, sdl: &mut String) {
        let _ = match self {
            Self::Authenticated => write!(sdl, " @authenticated"),
            Self::Policy(sets) => {
                write_sets(sdl, "policy(policies", sets);
                Ok(())
            }
            // It is in the `@override`.
            Self::OverrideLabel(_) => Ok(()),
            Self::Cost(weight) => write!(sdl, " @cost(weight: {weight})"),
            Self::ListSize {
                assumed_size,
                slicing_arguments,
                sized_fields,
                require_one_slicing_argument,
            } => {
                let strings = |name: &str, values: &[Text]| {
                    let quoted = |it: &Text| format!("\"{}\"", escape_string(it));
                    let values: Vec<_> = values.iter().map(quoted).collect();
                    (!values.is_empty()).then(|| format!("{name}: [{}]", values.join(", ")))
                };
                let arguments: Vec<_> = [
                    assumed_size.map(|size| format!("assumedSize: {size}")),
                    strings("slicingArguments", slicing_arguments),
                    strings("sizedFields", sized_fields),
                    require_one_slicing_argument
                        .map(|require| format!("requireOneSlicingArgument: {require}")),
                ]
                .into_iter()
                .flatten()
                .collect();
                match arguments.is_empty() {
                    true => write!(sdl, " @listSize"),
                    false => write!(sdl, " @listSize({})", arguments.join(", ")),
                }
            }
            Self::CacheTag(format) => {
                write!(sdl, " @cacheTag(format: \"{}\")", escape_string(format))
            }
            Self::Context(name) => write!(sdl, " @context(name: \"{}\")", escape_string(name)),
            Self::FromContext(field) => {
                write!(sdl, " @fromContext(field: \"{}\")", escape_string(field))
            }
        };
    }
}

/// Writes all of them but the label of an `@override`.
pub(super) fn write_directives(sdl: &mut String, directives: &[FederationDirective]) {
    for directive in directives {
        directive.write(sdl);
    }
}

/// The label of the `@override` of a field.
pub(super) fn override_label(directives: &[FederationDirective]) -> Option<&str> {
    directives.iter().find_map(|directive| match directive {
        FederationDirective::OverrideLabel(label) => Some(&**label),
        _ => None,
    })
}

/// Writes a directive and its argument, whose value is a list of sets. A set has spaces
/// between what is in it.
pub(super) fn write_sets(sdl: &mut String, directive_and_argument: &str, sets: &[Text]) {
    let write_set = |set: &Text| {
        let names: Vec<_> = set
            .split_whitespace()
            .map(|name| format!("\"{}\"", escape_string(name)))
            .collect();
        format!("[{}]", names.join(", "))
    };
    let sets: Vec<_> = sets.iter().map(write_set).collect();
    write!(sdl, " @{directive_and_argument}: [{}])", sets.join(", ")).ok();
}

/// What the SDL of a schema has to link.
pub(super) struct Used {
    pub version: FederationVersion,
    /// The names to import beside those that always are.
    imports: Vec<&'static str>,
}

impl Used {
    /// In the order in which they are imported.
    pub const NEWER: [&'static str; 7] = [
        "authenticated",
        "policy",
        "context",
        "fromContext",
        "cost",
        "listSize",
        "cacheTag",
    ];

    pub fn new(version: FederationVersion) -> Self {
        Self {
            version,
            imports: Vec::new(),
        }
    }

    pub fn add(&mut self, directives: &[FederationDirective]) {
        for directive in directives {
            self.version = self.version.max(directive.version());
            if let Some(name) = directive.import()
                && !self.imports.contains(&name)
            {
                self.imports.push(name);
            }
        }
    }

    pub fn imports(&self) -> impl Iterator<Item = &'static str> {
        Self::NEWER
            .into_iter()
            .filter(|name| self.imports.contains(name))
    }
}
