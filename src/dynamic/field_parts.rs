// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::mem::take;

use super::{
    Directive, InputValue, SchemaError, TypeRef,
    directive::to_meta_directive_invocation,
    field::{BoxComplexityFn, compute_complexity},
    input_value::move_meta_arguments,
};
use crate::{
    __private::map_for,
    CacheControl,
    hash::IndexMap,
    registry::{Deprecation, FederationDirective, MetaField, SchemaCoordinate, Text},
};

/// What the fields of objects, interfaces and subscriptions have in common. A setter that
/// one of them does not have leaves the default here.
#[derive(Debug)]
pub(crate) struct FieldParts {
    pub(super) visible: Option<fn(&crate::Context<'_>) -> bool>,
    pub(super) name: Text,
    pub(super) description: Option<Text>,
    pub(super) arguments: IndexMap<Text, InputValue>,
    /// The first name that was added twice.
    pub(super) duplicate: Option<Text>,
    pub(super) ty: TypeRef,
    pub(super) deprecation: Deprecation,
    pub(super) external: bool,
    pub(super) requires: Option<Text>,
    pub(super) provides: Option<Text>,
    pub(super) shareable: bool,
    pub(super) inaccessible: bool,
    pub(super) tags: Vec<Text>,
    pub(super) override_from: Option<Text>,
    pub(super) directives: Vec<Directive>,
    pub(super) requires_scopes: Vec<Text>,
    /// Whether it says itself that it is not the same for all subscribers.
    #[cfg(feature = "shared-subscriptions")]
    pub(super) unshared: bool,
    pub(super) federation: Vec<FederationDirective>,
}

impl FieldParts {
    pub(super) fn new(name: String, ty: TypeRef) -> Self {
        Self {
            visible: None,
            name: Text::Owned(name),
            description: None,
            arguments: IndexMap::default(),
            duplicate: None,
            ty,
            deprecation: Deprecation::NoDeprecated,
            external: false,
            requires: None,
            provides: None,
            shareable: false,
            inaccessible: false,
            tags: Vec::new(),
            override_from: None,
            directives: Vec::new(),
            requires_scopes: Vec::new(),
            #[cfg(feature = "shared-subscriptions")]
            unshared: false,
            federation: Vec::new(),
        }
    }
}

/// What a kind of field has for the registry.
pub(super) struct Registered<'a> {
    pub parts: &'a mut FieldParts,
    pub complexity: Option<&'a BoxComplexityFn>,
    pub cache_control: CacheControl,
    /// Whether it may be another for each subscriber: it says so, or a guard is asked before.
    #[cfg(feature = "shared-subscriptions")]
    pub unshared: bool,
    /// Whether its subscribers may have their answers together.
    #[cfg(feature = "shared-subscriptions")]
    pub shared: bool,
}

impl<'a> From<&'a mut FieldParts> for Registered<'a> {
    fn from(parts: &'a mut FieldParts) -> Self {
        Self {
            parts,
            complexity: None,
            cache_control: CacheControl::default(),
            #[cfg(feature = "shared-subscriptions")]
            unshared: false,
            #[cfg(feature = "shared-subscriptions")]
            shared: false,
        }
    }
}

/// What the registry has for the fields of a type. Their texts are moved, but for what a
/// request reads.
pub(super) fn register_fields<'a>(
    type_name: &Text,
    duplicate: Option<&Text>,
    fields: impl ExactSizeIterator<Item = Registered<'a>>,
) -> Result<IndexMap<Text, MetaField>, SchemaError> {
    if let Some(name) = duplicate {
        return Err(SchemaError::Duplicate {
            at: SchemaCoordinate::Type(type_name).member(name).to_string(),
        });
    }
    // They are numbered.
    if u16::try_from(fields.len()).is_err() {
        return Err(SchemaError::TooManyFields {
            at: type_name.to_string(),
        });
    }
    let mut metas = map_for(fields.len());
    for field in fields {
        let parts = field.parts;
        if let Some(argument) = &parts.duplicate {
            return Err(SchemaError::Duplicate {
                at: SchemaCoordinate::Type(type_name)
                    .member(&parts.name)
                    .argument(argument)
                    .to_string(),
            });
        }
        let name = take(&mut parts.name);
        let mut meta =
            MetaField::described(name.clone(), parts.description.take(), parts.ty.to_text());
        meta.set_args(move_meta_arguments(&mut parts.arguments));
        meta.set_deprecation(take(&mut parts.deprecation));
        meta.set_cache_control(field.cache_control);
        meta.set_visible(parts.visible);
        meta.set_external(parts.external);
        meta.set_requires(parts.requires.take());
        meta.set_provides(parts.provides.take());
        meta.set_shareable(parts.shareable);
        meta.set_inaccessible(parts.inaccessible);
        meta.set_tags(take(&mut parts.tags));
        meta.set_override_from(parts.override_from.take());
        meta.set_requires_scopes(take(&mut parts.requires_scopes));
        meta.set_federation(take(&mut parts.federation).into());
        meta.set_complexity(compute_complexity(field.complexity, type_name, &name));
        meta.set_directive_invocations(to_meta_directive_invocation(take(&mut parts.directives)));
        #[cfg(feature = "shared-subscriptions")]
        {
            meta.set_unshared(field.unshared);
            meta.set_shared(field.shared);
        }
        metas.insert(name, meta);
    }
    Ok(metas)
}
