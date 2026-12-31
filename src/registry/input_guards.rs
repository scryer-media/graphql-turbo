// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which input objects have a field with a guard. Whoever has a value of another type does
//! not look into it.

use std::sync::{Arc, PoisonError, RwLock};

use super::{EntityParam, MetaField, MetaInputValue, MetaType, MetaTypeName, Registry, Text};
use crate::{
    Context, InputType, Result,
    hash::{HashMap, HashSet, IndexMap},
    resolver_utils::Call,
};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::InputGuards as DynamicGuards;

/// What a macro writes for a guard: it asks it.
pub type InputGuardFn = for<'a> fn(&'a Context<'a>) -> Call<'a>;

// With a guard or without one, these are unwind safe, as they were in 2.0.
const _: fn() = || {
    fn unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    unwind_safe::<super::MetaInputValue>();
    unwind_safe::<super::MetaDirective>();
};

/// The guard of a field of an input object.
#[derive(Clone)]
pub(crate) enum InputGuard {
    Macro(InputGuardFn),
    #[cfg(feature = "dynamic-schema")]
    Dynamic(Arc<DynamicGuards>),
}

impl InputGuard {
    /// Fails if it does not agree.
    pub(crate) async fn check<'a>(&self, ctx: &'a Context<'a>) -> Result<()> {
        match self {
            Self::Macro(ask) => ask(ctx).agrees().await,
            #[cfg(feature = "dynamic-schema")]
            Self::Dynamic(guards) => guards.check(ctx).await,
        }
    }
}

/// A field of an input object that has a guard, or leads to one that has.
#[derive(Clone)]
pub(crate) struct GuardedInput {
    /// The number of its guard, see [`InputGuards::guard`].
    pub(crate) guard: Option<usize>,
    /// The type of the field, if there are guards in it.
    pub(crate) ty: Option<Text>,
}

/// Those of one input object, by their names.
pub(crate) type GuardedInputs = IndexMap<Text, GuardedInput>;

/// The input objects that have a field with a guard, or lead to one.
#[derive(Default)]
pub(crate) struct InputGuards {
    types: HashMap<Text, GuardedInputs>,
    /// Those of the fields of all types.
    all: Vec<InputGuard>,
    /// Whether an argument has a guard itself, as the field of an input object that it was
    /// has one.
    on_arguments: bool,
    /// What the resolvers for the entities of a type take: the names, each with the type.
    entity_params: HashMap<Text, Vec<(Text, Text)>>,
    /// The types among those that are not in the schema, as no key is of one. Nothing is
    /// known of what is in them until a resolver reads one.
    unlisted: HashSet<Text>,
    /// What was found out about these since, by their names.
    read: RwLock<HashMap<Text, Arc<Self>>>,
}

impl InputGuards {
    pub(super) fn add_entity_param(&mut self, entity: &Text, param: &EntityParam) {
        let ty = MetaTypeName::concrete_typename(&param.ty);
        let params = self.entity_params.entry(entity.clone()).or_default();
        // Two resolvers may take one of the same name, and of another type.
        if !params
            .iter()
            .any(|(name, other)| name == param.name && other == ty)
        {
            params.push((Text::Borrowed(param.name), Text::Owned(ty.to_owned())));
        }
    }

    /// Whether anything that a field or a directive takes has a guard.
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.types.is_empty() && !self.on_arguments
    }

    /// What the resolvers for the entities of a type take, if there may be guards in it.
    pub(crate) fn of_entity(&self, name: &str) -> &[(Text, Text)] {
        if self.types.is_empty() && self.unlisted.is_empty() {
            return &[];
        }
        self.entity_params.get(name).map_or(&[], Vec::as_slice)
    }

    /// Whether there may be guards in a value of this type, which can be a list.
    pub(crate) fn leads_to_any(&self, ty: &str) -> bool {
        self.types.contains_key(MetaTypeName::concrete_typename(ty))
    }

    /// Whether one of the arguments of a field may have one.
    pub(crate) fn guards(&self, field: &MetaField) -> bool {
        let guards = |arg: &MetaInputValue| arg.guard().is_some() || self.leads_to_any(arg.ty());
        !self.is_empty() && field.args().values().any(guards)
    }

    /// The guard of a field with this number.
    pub(crate) fn guard(&self, number: usize) -> Option<&InputGuard> {
        self.all.get(number)
    }

    /// The guarded fields of an input object.
    pub(crate) fn of_type(&self, name: &str) -> Option<&GuardedInputs> {
        self.types.get(name)
    }

    /// Those of the type of an entity's argument, and of the types that it leads to, if it
    /// is not in the schema and has any.
    pub(crate) fn of_unlisted(&self, name: &str) -> Option<Arc<Self>> {
        if !self.unlisted.contains(name) {
            return None;
        }
        let read = self.read.read().unwrap_or_else(PoisonError::into_inner);
        read.get(name).filter(|guards| !guards.is_empty()).cloned()
    }

    /// Finds out about the type of an entity's argument that is not in the schema. A
    /// resolver that reads one does this before.
    #[inline]
    pub(crate) fn learn<T: InputType>(&self) {
        if !self.unlisted.is_empty() {
            self.learn_type(&T::qualified_type_name(), T::create_type_info);
        }
    }

    fn learn_type(&self, name: &str, create: fn(&mut Registry) -> Text) {
        let name = MetaTypeName::concrete_typename(name);
        if !self.unlisted.contains(name) {
            return;
        }
        let read = self.read.read().unwrap_or_else(PoisonError::into_inner);
        if read.contains_key(name) {
            return;
        }
        drop(read);
        let mut registry = Registry::default();
        create(&mut registry);
        registry.find_input_guards();
        let guards = Arc::new(std::mem::take(&mut registry.input_guards));
        let mut read = self.read.write().unwrap_or_else(PoisonError::into_inner);
        read.insert(Text::Owned(name.to_owned()), guards);
    }
}

impl Registry {
    /// Finds the input objects with guards. Those that were found before stay, as they may
    /// not be in the schema any more.
    pub(super) fn find_input_guards(&mut self) {
        let is_guarded = |values: &IndexMap<Text, MetaInputValue>| {
            values.values().any(|value| value.guard().is_some())
        };
        let guards = &mut self.input_guards;
        guards.on_arguments = self.directives.values().any(|it| is_guarded(&it.args))
            || self.types.values().any(|ty| {
                let mut fields = ty.fields().into_iter().flat_map(IndexMap::values);
                fields.any(|field| is_guarded(field.args()))
            });
        let params = guards.entity_params.values().flatten();
        let missing =
            params.filter(|(_, ty)| !self.types.contains_key(ty) && !guards.types.contains_key(ty));
        // The first time is before any type is removed.
        if guards.unlisted.is_empty() {
            guards.unlisted = missing.map(|(_, ty)| ty.clone()).collect();
        }

        let inputs = || {
            self.types.iter().filter_map(|(name, ty)| match ty {
                MetaType::InputObject { input_fields, .. } => Some((name, input_fields)),
                MetaType::Scalar { .. }
                | MetaType::Object { .. }
                | MetaType::Interface { .. }
                | MetaType::Union { .. }
                | MetaType::Enum { .. } => None,
            })
        };
        let mut left: Vec<&str> = inputs()
            .filter(|(_, fields)| is_guarded(fields))
            .map(|(name, _)| &**name)
            .collect();
        if left.is_empty() {
            return;
        }
        let mut users: HashMap<&str, Vec<&str>> = HashMap::default();
        for (name, fields) in inputs() {
            for field in fields.values() {
                let ty = MetaTypeName::concrete_typename(field.ty());
                users.entry(ty).or_default().push(name);
            }
        }
        let mut found: HashSet<&str> = left.iter().copied().collect();
        while let Some(name) = left.pop() {
            for user in users.get(name).into_iter().flatten() {
                if found.insert(user) {
                    left.push(user);
                }
            }
        }
        for (name, fields) in inputs().filter(|(name, _)| found.contains(&***name)) {
            let all = &mut guards.all;
            let fields = fields.iter().filter_map(|(name, field)| {
                let ty = MetaTypeName::concrete_typename(field.ty());
                let guard = field.guard().map(|guard| {
                    all.push(guard.clone());
                    all.len() - 1
                });
                let ty = found.contains(ty).then(|| Text::Owned(ty.to_owned()));
                (guard.is_some() || ty.is_some())
                    .then(|| (name.clone(), GuardedInput { guard, ty }))
            });
            let fields = fields.collect();
            guards.types.insert(name.clone(), fields);
        }
    }
}
