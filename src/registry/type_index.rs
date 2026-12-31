// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use super::{
    MetaField, MetaInputValue, MetaType, MetaTypeName, Registry, SchemaError, Text, is_system_type,
};
use crate::{by_name::sort_map, hash::IndexMap};

/// Where a type is in [`Registry::types`].
///
/// It is right from when the schema is finished, as the types do not change any more
/// then. Before that it is where the type was when it was asked for, or unknown, and
/// [`Registry::index_types`] finds those that are elsewhere by their names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeIndex(u32);

impl Default for TypeIndex {
    fn default() -> Self {
        Self::UNKNOWN
    }
}

impl TypeIndex {
    const UNKNOWN: Self = Self(u32::MAX);

    pub(crate) fn of(at: usize) -> Self {
        u32::try_from(at).map_or(Self::UNKNOWN, Self)
    }

    fn get(self) -> Option<usize> {
        match self {
            Self::UNKNOWN => None,
            Self(at) => usize::try_from(at).ok(),
        }
    }
}

/// Goes from type to type, and to none twice.
struct Walk {
    seen: Vec<bool>,
    left: Vec<usize>,
}

impl Walk {
    fn add(&mut self, at: TypeIndex) {
        if let Some(at) = at.get()
            && let Some(seen) = self.seen.get_mut(at)
            && !std::mem::replace(seen, true)
        {
            self.left.push(at);
        }
    }

    fn add_inputs(&mut self, values: &IndexMap<Text, MetaInputValue>) {
        values.values().for_each(|value| self.add(value.type_index));
    }
}

impl MetaField {
    /// The type of the field without the lists and non-nulls around it.
    #[inline]
    pub(crate) fn concrete_type<'a>(&self, registry: &'a Registry) -> Option<&'a MetaType> {
        registry.type_at(self.type_index, self.ty())
    }
}

impl MetaInputValue {
    /// The type of the value without the lists and non-nulls around it.
    #[inline]
    pub(crate) fn concrete_type<'a>(&self, registry: &'a Registry) -> Option<&'a MetaType> {
        registry.type_at(self.type_index, self.ty())
    }
}

impl Registry {
    #[inline]
    fn type_at(&self, at: TypeIndex, ty: &str) -> Option<&MetaType> {
        match at.get().and_then(|at| self.types.get_index(at)) {
            Some((_, ty)) => Some(ty),
            None => self.concrete_type_by_name(ty),
        }
    }

    /// Puts the types in the order of their names, which is the one that all who go
    /// over them see.
    pub(crate) fn sort_types(&mut self) {
        if !self.types.keys().is_sorted() {
            let mut places = vec![TypeIndex::UNKNOWN; self.types.len()];
            for (to, from) in sort_map(&mut self.types).into_iter().enumerate() {
                places[from] = TypeIndex::of(to);
            }
            self.moved(&places);
        }
    }

    /// Removes the types that nothing in the schema leads to.
    pub fn remove_unused_types(&mut self) {
        self.index_types();
        // What only resolvers for entities take is not there after this.
        #[cfg(feature = "resolvers")]
        if !self.entity_params.is_empty() {
            self.find_input_guards();
        }
        let mut walk = Walk {
            seen: vec![false; self.types.len()],
            left: Vec::new(),
        };
        for directive in self.directives.values() {
            walk.add_inputs(&directive.args);
        }
        let roots = [
            Some(&self.query_type),
            self.mutation_type.as_ref(),
            self.subscription_type.as_ref(),
        ];
        for root in roots.into_iter().flatten() {
            walk.add(self.index_of(root));
        }
        for (at, ty) in self.types.values().enumerate() {
            if !ty.keys().is_empty() {
                walk.add(TypeIndex::of(at));
            }
        }
        while let Some(at) = walk.left.pop() {
            self.take_back(at);
            let Some((name, ty)) = self.types.get_index(at) else {
                continue;
            };
            for interface in self.implements.get(name).into_iter().flatten() {
                walk.add(self.index_of(interface));
            }
            for ty in ty.possible_types().into_iter().flatten() {
                walk.add(self.index_of(ty));
            }
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                walk.add(field.type_index);
                walk.add_inputs(field.args());
            }
            if let MetaType::InputObject { input_fields, .. } = ty {
                walk.add_inputs(input_fields);
            }
        }

        // Nothing leads to the others.
        self.lent.clear();
        let mut seen = walk.seen.into_iter();
        let mut left = 0..;
        let mut places = Vec::with_capacity(self.types.len());
        self.types.retain(|name, _| {
            let is_used = seen.next().unwrap_or(true) || is_system_type(name);
            let place = is_used.then(|| left.next()).flatten();
            places.push(place.map_or(TypeIndex::UNKNOWN, TypeIndex::of));
            is_used
        });
        self.moved(&places);
    }

    /// Tells each field where its type is, after the types moved from the place that
    /// each of these has among them to the place that it says.
    fn moved(&mut self, places: &[TypeIndex]) {
        // It goes by where the types were.
        self.recent = Default::default();
        let place = |at: usize| places.get(at).and_then(|at| at.get());
        self.lent = std::mem::take(&mut self.lent)
            .into_iter()
            .filter_map(|(member, lent)| Some((place(member)?, lent.within(place(lent.merged)?))))
            .collect();
        self.each_index(&mut |index| {
            let place = index.get().and_then(|at| places.get(at));
            *index = place.copied().unwrap_or_default();
        });
    }

    /// Checks the registry, to which nothing is added after this.
    ///
    /// # Errors
    ///
    /// Returns the first rule that the schema breaks.
    pub(crate) fn finish(&mut self) -> Result<(), SchemaError> {
        self.recent = Default::default();
        self.types.shrink_to_fit();
        self.sort_types();
        self.index_types();
        self.check()?;
        self.inherit_secrets();
        self.find_cache_control();
        self.find_abstract_types();
        #[cfg(feature = "resolvers")]
        self.find_input_guards();
        // The guards of inputs are among what it looks at.
        #[cfg(feature = "shared-subscriptions")]
        self.inherit_unshared();
        Ok(())
    }

    /// Tells each field, argument and input field where its type is.
    fn index_types(&mut self) {
        // They are in the types that are looked in, so that all are found first.
        let mut found = Vec::with_capacity(self.count_indexes());
        for directive in self.directives.values() {
            self.find_types(&directive.args, &mut found);
        }
        for ty in self.types.values() {
            if let MetaType::InputObject { input_fields, .. } = ty {
                self.find_types(input_fields, &mut found);
            }
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                found.push(self.index_from(field.type_index, field.ty()));
                self.find_types(field.args(), &mut found);
            }
        }

        let mut found = found.into_iter();
        self.each_index(&mut |index| *index = found.next().unwrap_or_default());
    }

    fn count_indexes(&self) -> usize {
        let directives = self.directives.values().map(|it| it.args.len());
        let types = self.types.values().map(|ty| match ty {
            MetaType::InputObject { input_fields, .. } => input_fields.len(),
            MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                fields.values().map(|field| 1 + field.args().len()).sum()
            }
            MetaType::Scalar { .. } | MetaType::Union { .. } | MetaType::Enum { .. } => 0,
        });
        directives.chain(types).sum()
    }

    /// In the order in which [`index_types`](Self::index_types) finds them.
    fn each_index(&mut self, call: &mut dyn FnMut(&mut TypeIndex)) {
        for directive in self.directives.values_mut() {
            each_input(&mut directive.args, call);
        }
        for ty in self.types.values_mut() {
            match ty {
                MetaType::InputObject { input_fields, .. } => each_input(input_fields, call),
                MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                    for field in fields.values_mut() {
                        call(&mut field.type_index);
                        if let Some(args) = field.args_if_any_mut() {
                            each_input(args, call);
                        }
                    }
                }
                MetaType::Scalar { .. } | MetaType::Union { .. } | MetaType::Enum { .. } => {}
            }
        }
    }

    fn find_types(&self, values: &IndexMap<Text, MetaInputValue>, found: &mut Vec<TypeIndex>) {
        let index = |value: &MetaInputValue| self.index_from(value.type_index, value.ty());
        found.extend(values.values().map(index));
    }

    /// `at` if that is where the type is, and else where one of its name is.
    fn index_from(&self, at: TypeIndex, ty: &str) -> TypeIndex {
        let ty = MetaTypeName::concrete_typename(ty);
        match at.get().and_then(|at| self.types.get_index(at)) {
            Some((name, _)) if name == ty => at,
            _ => self.index_of(ty),
        }
    }

    /// Where the type of this name is, which has nothing around it.
    fn index_of(&self, name: &str) -> TypeIndex {
        let at = self.types.get_index_of(name);
        at.map_or(TypeIndex::UNKNOWN, TypeIndex::of)
    }
}

fn each_input(values: &mut IndexMap<Text, MetaInputValue>, call: &mut dyn FnMut(&mut TypeIndex)) {
    values
        .values_mut()
        .for_each(|value| call(&mut value.type_index));
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use super::*;
    use crate::*;

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Zebra {
        ants: Option<Vec<Ant>>,
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Ant {
        legs: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct Moth {
        wings: Vec<Option<i64>>,
    }

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn moths(&self, _zebra: Zebra) -> Option<Vec<Moth>> {
            None
        }
    }

    /// Whether each knows the type that its name is of.
    fn check(registry: &Registry) {
        let name_of = |ty: Option<&MetaType>| ty.map(|ty| ty.name().to_string());
        let check = |at: TypeIndex, ty: &str| {
            assert_ne!(at, TypeIndex::UNKNOWN, "{ty}");
            let name = MetaTypeName::concrete_typename(ty);
            assert_eq!(name_of(registry.type_at(at, "")).as_deref(), Some(name));
        };
        for ty in registry.types.values() {
            for field in ty.fields().into_iter().flat_map(IndexMap::values) {
                check(field.type_index, field.ty());
                for arg in field.args().values() {
                    check(arg.type_index, arg.ty());
                }
            }
            if let MetaType::InputObject { input_fields, .. } = ty {
                for field in input_fields.values() {
                    check(field.type_index, field.ty());
                }
            }
        }
        for directive in registry.directives.values() {
            for arg in directive.args.values() {
                check(arg.type_index, arg.ty());
            }
        }
        assert!(registry.types.keys().is_sorted());
        assert!(registry.types.iter().all(|(name, ty)| name == ty.name()));
    }

    #[test]
    fn each_field_knows_its_type() {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        // One that is added late, and is before the others.
        let schema = schema.register_input_type::<Aphid>().finish().unwrap();
        check(schema.registry());
        assert!(schema.registry().types.contains_key("Aphid"));
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Aphid {
        ant: Option<Ant>,
    }

    #[test]
    fn before_that_it_is_found_by_its_name() {
        let mut registry =
            Schema::<Query, EmptyMutation, EmptySubscription>::create_registry(Default::default());
        let ty = |registry: &Registry| {
            let field = registry.types["Query"].field_by_name("moths").unwrap();
            assert_eq!(field.concrete_type(registry).unwrap().name(), "Moth");
            field.type_index
        };
        let set = |registry: &mut Registry, index| {
            let Some(MetaType::Object { fields, .. }) = registry.types.get_mut("Query") else {
                unreachable!("it is an object")
            };
            fields["moths"].type_index = index;
        };
        ty(&registry);
        set(&mut registry, TypeIndex::UNKNOWN);
        assert_eq!(ty(&registry), TypeIndex::UNKNOWN);
        registry.index_types();
        assert_ne!(ty(&registry), TypeIndex::UNKNOWN);
        // One that is not right any more, as a directive can move the types.
        for wrong in [0, 1, 1000] {
            set(&mut registry, TypeIndex(wrong));
            registry.finish().unwrap();
            check(&registry);
        }
    }

    /// Only what something leads to is left, and all of it knows where that is.
    #[test]
    fn types_that_nothing_leads_to() {
        let mut registry = Registry::new(
            crate::registry::RootNames {
                query: "Query".into(),
                mutation: None,
                subscription: None,
            },
            Default::default(),
        );
        <Aphid as InputType>::create_type_info(&mut registry);
        assert!(registry.types.contains_key("Aphid"));
        <Query as OutputType>::create_type_info(&mut registry);
        registry.remove_unused_types();
        registry.sort_types();
        let names: Vec<_> = registry.types.keys().map(AsRef::as_ref).collect();
        let used = [
            "Ant", "Boolean", "Float", "ID", "Int", "Moth", "Query", "String", "Zebra",
        ];
        assert_eq!(names, used);
        check(&registry);
    }

    #[cfg(feature = "dynamic-schema")]
    #[test]
    fn so_does_one_of_a_dynamic_schema() {
        use crate::dynamic::{Field, FieldFuture, InputObject, InputValue, Object, TypeRef};

        let field = |name| {
            Field::new(name, TypeRef::named_nn_list("Moth"), |_| {
                FieldFuture::Value(None)
            })
        };
        let moths = field("moths").argument(InputValue::new("zebra", TypeRef::named("Zebra")));
        let schema = dynamic::Schema::build("Query", None, None)
            .register(Object::new("Query").field(moths))
            .register(
                InputObject::new("Zebra").field(InputValue::new("next", TypeRef::named("Zebra"))),
            )
            .register(Object::new("Moth").field(field("others")))
            .finish()
            .unwrap();
        check(&schema.0.env.registry);
    }
}
