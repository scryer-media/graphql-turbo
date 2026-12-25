// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::convert::Infallible;

use crate::SelectionField;

/// A selection performed by a query.
///
/// Without the feature `resolvers` there is never one.
pub struct Lookahead<'a> {
    _query: &'a (),
    never: Infallible,
}

#[allow(missing_docs)]
impl<'a> Lookahead<'a> {
    #[must_use]
    pub fn field(&self, _name: &str) -> Self {
        match self.never {}
    }

    pub fn exists(&self) -> bool {
        match self.never {}
    }

    pub fn selection_fields(&self) -> Vec<SelectionField<'a>> {
        match self.never {}
    }
}

impl<'a> From<SelectionField<'a>> for Lookahead<'a> {
    fn from(field: SelectionField<'a>) -> Self {
        field.never()
    }
}

impl<'a> TryFrom<&[SelectionField<'a>]> for Lookahead<'a> {
    type Error = ();

    fn try_from(fields: &[SelectionField<'a>]) -> Result<Self, Self::Error> {
        fields.first().map(|field| field.never()).ok_or(())
    }
}
