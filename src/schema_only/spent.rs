// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Without the feature `resolvers` there is no request whose values are counted.

use crate::Value;

#[derive(Copy, Clone)]
pub(crate) struct Values<'a>(std::marker::PhantomData<&'a ()>);

impl Values<'_> {
    pub(crate) const UNCOUNTED: Self = Self(std::marker::PhantomData);

    pub(crate) const fn add(self, _count: usize) -> bool {
        true
    }
}

pub(crate) const fn literal_weight(_value: &graphql_turbo_value::Value) -> usize {
    0
}

pub(crate) const fn weight(_value: &Value) -> usize {
    0
}
