// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the objects of an interface say, for those who only see the interface.

use super::{CacheControl, MetaField, MetaType, Registry, Text};
use crate::hash::HashMap;

/// What counts for a selection on an interface or a union, as it may be on each of the
/// objects that this can be.
#[derive(Default)]
pub(crate) struct AbstractType {
    /// How long the objects may be cached.
    cache_control: CacheControl,
    /// The fields for which an object says something.
    fields: HashMap<Text, AbstractField>,
}

struct AbstractField {
    /// How long the field may be cached, with the object that it is of.
    cache_control: CacheControl,
}

impl Registry {
    /// How long a field may be cached that is selected on this type, if that is an
    /// interface or a union: what the objects say of it.
    pub(crate) fn cache_control_of_objects(&self, ty: &MetaType, field: &str) -> CacheControl {
        // Most schemas have none of these.
        if self.abstract_types.is_empty() || !ty.is_abstract() {
            return CacheControl::default();
        }
        let Some(ty) = self.abstract_types.get(ty.name()) else {
            return CacheControl::default();
        };
        if field == "__typename" {
            return ty.cache_control;
        }
        let field = ty.fields.get(field);
        field.map_or_else(CacheControl::default, |field| field.cache_control)
    }

    /// How long a field of an object or an interface may be cached, without what the
    /// object says itself.
    pub(crate) fn field_cache_control(&self, parent: &MetaType, field: &MetaField) -> CacheControl {
        if field.cache_control.has_max_age() {
            return field.cache_control;
        }
        let answered = match field.concrete_type(self) {
            Some(ty) if ty.is_composite() => ty.is_entity_union() || !ty.lacks_max_age(),
            _ => !self.is_root(parent.name()) || !parent.lacks_max_age(),
        };
        if answered {
            field.cache_control
        } else {
            field.cache_control.merge(&self.max_age_if_unset())
        }
    }

    /// Puts together what the objects say that each interface and union can be. This is
    /// once for a schema, so that a request has one place to look at for a field.
    pub(super) fn find_abstract_types(&mut self) {
        let mut found = HashMap::default();
        for (name, ty) in &self.types {
            // A request names the entities itself, which are what it asks for.
            if !self.uses_cache_control || !ty.is_abstract() || ty.is_entity_union() {
                continue;
            }
            let of_type = self.look_at_objects(ty);
            if of_type.cache_control != CacheControl::default() || !of_type.fields.is_empty() {
                found.insert(name.clone(), of_type);
            }
        }
        self.abstract_types = found;
    }

    fn look_at_objects(&self, ty: &MetaType) -> AbstractType {
        let names = ty.possible_types().into_iter().flatten();
        let objects: Vec<_> = names
            .filter_map(|name| match self.types.get(name) {
                Some(object @ MetaType::Object { cache_control, .. }) => {
                    Some((object, *cache_control))
                }
                _ => None,
            })
            .collect();
        let all = |of: &dyn Fn(&MetaType) -> CacheControl| {
            objects
                .iter()
                .fold(CacheControl::default(), |all, (object, own)| {
                    all.merge(own).merge(&of(object))
                })
        };
        let mut fields = HashMap::default();
        for name in ty.fields().into_iter().flat_map(|fields| fields.keys()) {
            let cache_control = all(&|object| {
                let field = object.field_by_name(name);
                field.map_or_else(CacheControl::default, |field| {
                    self.field_cache_control(object, field)
                })
            });
            if cache_control != CacheControl::default() {
                fields.insert(name.clone(), AbstractField { cache_control });
            }
        }
        AbstractType {
            cache_control: all(&|_| CacheControl::default()),
            fields,
        }
    }

    /// Marks the arguments of an interface as secret that are so for one of the types
    /// that implement it: a value that is written for the interface goes to these.
    pub(super) fn inherit_secrets(&mut self) {
        let mut secrets = Vec::new();
        for (name, interfaces) in &self.implements {
            let fields = self.types.get(name).and_then(MetaType::fields);
            for (field, meta) in fields.into_iter().flatten() {
                for (argument, _) in meta.args.iter().filter(|(_, value)| value.is_secret) {
                    let found = interfaces.iter().cloned();
                    secrets.extend(found.map(|of| (of, field.clone(), argument.clone())));
                }
            }
        }
        for (interface, field, argument) in secrets {
            if let Some(MetaType::Interface { fields, .. }) = self.types.get_mut(&interface)
                && let Some(field) = fields.get_mut(&field)
                && let Some(argument) = field.args.get_mut(&argument)
            {
                argument.is_secret = true;
            }
        }
    }
}
