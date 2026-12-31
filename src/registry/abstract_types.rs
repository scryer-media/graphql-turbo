// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the objects of an interface say, for those who only see the interface.

#[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
use super::UnsharedBy;
use super::{CacheControl, MetaField, MetaType, Registry, Text};
use crate::hash::{HashMap, IndexMap};

/// What counts for a selection on an interface or a union, as it may be on each of the
/// objects that this can be.
#[derive(Default)]
pub(crate) struct AbstractType {
    /// How long the objects may be cached.
    cache_control: CacheControl,
    /// The fields for which an object says something.
    fields: HashMap<Text, AbstractField>,
}

#[derive(Default)]
struct AbstractField {
    /// How long the field may be cached, with the object that it is of.
    cache_control: CacheControl,
    /// Where the fields are that calculate their complexity: the type in
    /// [`Registry::types`], and the field in that.
    costs: Vec<(usize, usize)>,
    /// Whether an object leaves the complexity of the field as it is by default.
    has_default_cost: bool,
}

impl AbstractField {
    fn says_something(&self) -> bool {
        self.cache_control != CacheControl::default() || !self.costs.is_empty()
    }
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

    /// The fields of the objects that calculate a complexity, for a field that is
    /// selected on this interface, and whether there are others that do not. It is
    /// `None` if none of them does.
    pub(crate) fn costs_of_objects<'a>(
        &'a self,
        ty: &MetaType,
        field: &str,
    ) -> Option<(impl Iterator<Item = &'a MetaField>, bool)> {
        // Most schemas have none of these.
        if self.abstract_types.is_empty() {
            return None;
        }
        let of_field = self.abstract_types.get(ty.name())?.fields.get(field)?;
        if of_field.costs.is_empty() {
            return None;
        }
        let fields = of_field.costs.iter().filter_map(|(ty, field)| {
            let (_, ty) = self.types.get_index(*ty)?;
            let (_, field) = ty.fields()?.get_index(*field)?;
            Some(field)
        });
        Some((fields, of_field.has_default_cost))
    }

    /// How long a field of an object or an interface may be cached, without what the
    /// object says itself.
    pub(crate) fn field_cache_control(&self, parent: &MetaType, field: &MetaField) -> CacheControl {
        if field.cache_control().has_max_age() {
            return *field.cache_control();
        }
        let answered = match field.concrete_type(self) {
            Some(ty) if ty.is_composite() => ty.is_entity_union() || !ty.lacks_max_age(),
            _ => !self.is_root(parent.name()) || !parent.lacks_max_age(),
        };
        if answered {
            *field.cache_control()
        } else {
            field.cache_control().merge(&self.max_age_if_unset())
        }
    }

    /// Puts together what the objects say that each interface and union can be. This is
    /// once for a schema, so that a request has one place to look at for a field.
    pub(super) fn find_abstract_types(&mut self) {
        let mut found = HashMap::default();
        for (name, ty) in &self.types {
            // A request names the entities itself, which are what it asks for.
            if !ty.is_abstract() || ty.is_entity_union() {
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
        let mut of_type = AbstractType::default();
        // Hardly any schema has one of these, and then there is nothing to look up.
        if !self.uses_cache_control && !self.calculates_complexity(ty) {
            return of_type;
        }
        for name in ty.possible_types().into_iter().flatten() {
            let Some((at, _, object)) = self.types.get_full(name) else {
                continue;
            };
            let MetaType::Object { cache_control, .. } = object else {
                continue;
            };
            if self.uses_cache_control {
                of_type.cache_control = of_type.cache_control.merge(cache_control);
            }
            for name in ty.fields().into_iter().flat_map(IndexMap::keys) {
                let found = object.fields().and_then(|fields| fields.get_full(name));
                let Some((field_at, _, field)) = found else {
                    continue;
                };
                let of_field = of_type.fields.entry(name.clone()).or_default();
                if self.uses_cache_control {
                    let policy = self.field_cache_control(object, field).merge(cache_control);
                    of_field.cache_control = of_field.cache_control.merge(&policy);
                }
                if field.complexity().is_some() {
                    of_field.costs.push((at, field_at));
                } else {
                    of_field.has_default_cost = true;
                }
            }
        }
        of_type.fields.retain(|_, field| field.says_something());
        of_type
    }

    /// Whether one of the objects of an interface does so for one of its fields.
    fn calculates_complexity(&self, ty: &MetaType) -> bool {
        // What is selected on a union is `__typename`.
        ty.fields().is_some()
            && ty.possible_types().into_iter().flatten().any(|name| {
                let fields = self.types.get(name).and_then(MetaType::fields);
                fields
                    .is_some_and(|fields| fields.values().any(|field| field.complexity().is_some()))
            })
    }

    /// Why a field may be another for each of those who ask for it, for all that its type
    /// and the types that implement it say. So may one that takes an input with a guard, as
    /// that is asked with the data of a subscriber.
    #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
    pub(crate) fn unshared_by(&self, field: &MetaField) -> Option<UnsharedBy> {
        let takes_guarded = || self.input_guards.guards(field);
        let by = field.unshared_by();
        by.or_else(|| takes_guarded().then_some(UnsharedBy::GuardedInput))
    }

    /// Marks the fields of an interface that are not the same for all subscribers in one of
    /// the types that implement it: what is selected on the interface may be that. The guards
    /// of the inputs have to be found before.
    #[cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]
    pub(super) fn inherit_unshared(&mut self) {
        let mut unshared = Vec::new();
        for (name, ty) in &self.types {
            let MetaType::Interface { fields, .. } = ty else {
                continue;
            };
            for object in ty.possible_types().into_iter().flatten() {
                let object = self.types.get(object).and_then(MetaType::fields);
                let Some(object) = object else { continue };
                unshared.extend(fields.keys().filter_map(|field| {
                    let by = self.unshared_by(object.get(field)?)?;
                    Some((name.clone(), field.clone(), by))
                }));
            }
        }
        for (interface, field, by) in unshared {
            if let Some(MetaType::Interface { fields, .. }) = self.types.get_mut(&interface)
                && let Some(field) = fields.get_mut(&field)
            {
                field.set_unshared_by(by);
            }
        }
    }

    /// Marks the arguments of an interface as secret that are so for one of the types
    /// that implement it: a value that is written for the interface goes to these.
    pub(super) fn inherit_secrets(&mut self) {
        let mut secrets = Vec::new();
        for (name, interfaces) in &self.implements {
            let fields = self.types.get(name).and_then(MetaType::fields);
            for (field, meta) in fields.into_iter().flatten() {
                for (argument, _) in meta.args().iter().filter(|(_, value)| value.is_secret()) {
                    let found = interfaces.iter().cloned();
                    secrets.extend(found.map(|of| (of, field.clone(), argument.clone())));
                }
            }
        }
        for (interface, field, argument) in secrets {
            if let Some(MetaType::Interface { fields, .. }) = self.types.get_mut(&interface)
                && let Some(field) = fields.get_mut(&field)
                && let Some(argument) = field.args_mut().get_mut(&argument)
            {
                argument.set_is_secret(true);
            }
        }
    }
}
