// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    Context, Object, Result,
    hash::HashSet,
    model::{__InputValue, __Type},
    registry,
};

pub struct __Field<'a> {
    pub registry: &'a registry::Registry,
    pub visible_types: &'a HashSet<&'a str>,
    pub field: &'a registry::MetaField,
}

/// Object and Interface types are described by a list of Fields, each of which
/// has a name, potentially a list of arguments, and a return type.
#[Object(internal, name = "__Field")]
impl<'a> __Field<'a> {
    #[inline]
    async fn name(&self) -> &str {
        self.field.name()
    }

    #[inline]
    async fn description(&self) -> Option<&str> {
        self.field.description()
    }

    async fn args(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = false)] include_deprecated: bool,
    ) -> Vec<__InputValue<'a>> {
        let args = self.field.args();
        __InputValue::visible(
            self.registry,
            self.visible_types,
            args,
            ctx,
            include_deprecated,
        )
    }

    #[graphql(name = "type")]
    async fn ty(&self) -> Result<__Type<'a>> {
        __Type::of(self.registry, self.visible_types, self.field.ty())
    }

    #[inline]
    async fn is_deprecated(&self) -> bool {
        self.field.deprecation().is_deprecated()
    }

    #[inline]
    async fn deprecation_reason(&self) -> Option<&str> {
        self.field.deprecation().reason()
    }
}
