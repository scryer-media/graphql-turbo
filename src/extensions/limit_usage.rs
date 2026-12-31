// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    LimitKind, LimitMode, ValidationResult,
    budget::Values,
    schema::SchemaEnvInner,
    validation::{Limits, Measured},
};

/// What a request used of the limits. What it has before it runs is kept for its answers,
/// and each of these has the rest of its own.
#[derive(Debug)]
pub(crate) struct LimitsUsed {
    pub(crate) mode: LimitMode,
    pub(crate) is_shared: bool,
    pub(crate) costs: ValidationResult,
    /// `None` if an extension answered in place of the rules.
    pub(crate) measured: Option<Measured>,
    /// `None` if the request came with a document that somebody else parsed.
    pub(crate) items: Option<usize>,
    /// The most that one of the steps read which each may read as many: the check of the
    /// variables, the validation, and the fields, of which it is the most held at once.
    pub(crate) input_values: usize,
    /// What the fields read in all.
    pub(crate) input_reads: usize,
    pub(crate) execution_errors: usize,
    pub(crate) response_bytes: usize,
}

impl LimitsUsed {
    pub(crate) fn new(mode: LimitMode) -> Self {
        Self {
            mode,
            is_shared: false,
            costs: ValidationResult::default(),
            measured: None,
            items: None,
            input_values: 0,
            input_reads: 0,
            execution_errors: 0,
            response_bytes: 0,
        }
    }

    /// Notes what a step read.
    pub(crate) fn note(&mut self, values: Values<'_>) {
        self.input_values = self.input_values.max(values.used());
    }
}

/// What a request, or an event of a subscription, used of each limit. See
/// [`Extension::limits_used`](super::Extension::limits_used).
///
/// A request is refused for a limit if it used more than that.
#[derive(Debug)]
pub struct LimitUsage<'a> {
    used: &'a LimitsUsed,
    in_force: &'a Limits,
    configured: &'a Limits,
}

impl<'a> LimitUsage<'a> {
    pub(super) fn new(used: &'a LimitsUsed, env: &'a SchemaEnvInner) -> Self {
        Self {
            used,
            in_force: env.limits_of(used.mode),
            configured: env.limits_of(LimitMode::Strict),
        }
    }

    /// Which limits the request was held to.
    #[must_use]
    pub fn mode(&self) -> LimitMode {
        self.used.mode
    }

    /// Whether the request is of a batch, whose requests use up some of the limits together.
    /// Then these numbers are those of all of them up to now, which depends on the order in
    /// which they are done.
    #[must_use]
    pub fn is_shared(&self) -> bool {
        self.used.is_shared
    }

    /// How much was used, or `None` if it is not known. That is so for the items of a
    /// document that was parsed before the request came to the schema, and for the document
    /// as a whole if an extension answered in place of the validation.
    ///
    /// The input values are the most that resolvers held at once, or that the check of the
    /// variables or the validation went through if that is more. The input reads are all that
    /// resolvers read, also what they hold no more. Both are those beyond the ones that the
    /// request has itself.
    #[must_use]
    pub fn used(&self, kind: LimitKind) -> Option<usize> {
        let measured = self.used.measured.as_ref();
        match kind {
            LimitKind::Complexity => Some(self.used.costs.complexity),
            LimitKind::Depth => Some(self.used.costs.depth),
            LimitKind::Selections => Some(self.used.costs.selections),
            LimitKind::Aliases => measured.map(|it| it.aliases),
            LimitKind::RecursiveDepth => measured.map(|it| it.recursive_depth),
            LimitKind::NestedSelections => measured.map(|it| it.nested_selections),
            LimitKind::Directives => measured.map(|it| it.directives),
            LimitKind::NestedDirectives => measured.map(|it| it.nested_directives),
            LimitKind::IntrospectionDepth => measured.map(|it| it.introspection_depth),
            LimitKind::FieldComparisons => measured.map(|it| it.comparisons),
            LimitKind::DocumentItems => self.used.items,
            // One with an error does not run.
            LimitKind::ValidationErrors => Some(0),
            LimitKind::InputValues => Some(self.used.input_values),
            LimitKind::InputReads => Some(self.used.input_reads),
            LimitKind::ExecutionErrors => Some(self.used.execution_errors),
            LimitKind::ResponseBytes => Some(self.used.response_bytes),
        }
    }

    /// The limit that the request was held to, or `None` if there is none.
    #[must_use]
    pub fn limit(&self, kind: LimitKind) -> Option<usize> {
        number(self.in_force, kind)
    }

    /// The limit of a request with [`LimitMode::Strict`], which is what the setter of the
    /// schema says or the default, or `None` if there is none.
    #[must_use]
    pub fn configured(&self, kind: LimitKind) -> Option<usize> {
        number(self.configured, kind)
    }
}

/// Nothing is larger than the largest number, so that is none.
fn number(limits: &Limits, kind: LimitKind) -> Option<usize> {
    limits.of(kind).filter(|limit| *limit != usize::MAX)
}
