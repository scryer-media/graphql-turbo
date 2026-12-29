// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "resolvers")]
use crate::{
    Context,
    hash::IndexMap,
    registry::{has_visible_type, is_visible},
};
use crate::{Object, Result, hash::HashSet, model::__Type, registry};

pub struct __InputValue<'a> {
    pub registry: &'a registry::Registry,
    pub visible_types: &'a HashSet<&'a str>,
    pub input_value: &'a registry::MetaInputValue,
}

#[cfg(feature = "resolvers")]
impl<'a> __InputValue<'a> {
    /// Those that the request may see, of arguments or of the fields of an input object.
    pub(super) fn visible(
        registry: &'a registry::Registry,
        visible_types: &'a HashSet<&'a str>,
        values: &'a IndexMap<registry::Text, registry::MetaInputValue>,
        ctx: &Context<'_>,
        include_deprecated: bool,
    ) -> Vec<Self> {
        values
            .values()
            .filter(|value| include_deprecated || !value.deprecation().is_deprecated())
            .filter(|value| is_visible(ctx, value.visible()))
            .filter(|value| has_visible_type(visible_types, value.ty()))
            .map(|input_value| Self {
                registry,
                visible_types,
                input_value,
            })
            .collect()
    }
}

/// Arguments provided to Fields or Directives and the input fields of an
/// InputObject are represented as Input Values which describe their type and
/// optionally a default value.
#[Object(internal, name = "__InputValue")]
impl<'a> __InputValue<'a> {
    #[inline]
    async fn name(&self) -> &str {
        self.input_value.name()
    }

    #[inline]
    async fn description(&self) -> Option<&str> {
        self.input_value.description()
    }

    #[graphql(name = "type")]
    #[inline]
    async fn ty(&self) -> Result<__Type<'a>> {
        __Type::of(self.registry, self.visible_types, self.input_value.ty())
    }

    #[inline]
    async fn default_value(&self) -> Option<&str> {
        self.input_value.default_value()
    }

    #[inline]
    async fn is_deprecated(&self) -> bool {
        self.input_value.deprecation().is_deprecated()
    }

    #[inline]
    async fn deprecation_reason(&self) -> Option<&str> {
        self.input_value.deprecation().reason()
    }
}
